import AppKit
import Foundation

// NSPasteboard helper. pbpaste/pbcopy only speak text, so an image copy
// never left the Mac. stdout for `read` is raw bytes; `info` is one line:
// "<changeCount> <mime>" with mime empty when the pasteboard has neither.

let args = CommandLine.arguments
guard args.count >= 2 else { fputs("usage: clipboard-tool info|read|write [mime]\\n", stderr); exit(2) }

let pb = NSPasteboard.general
let textMime = "text/plain;charset=utf-8"
let imageMime = "image/png"
let fileMime = "application/x-aetherflow-file"

func safeName(_ name: String) -> Bool {
    !name.isEmpty && name != "." && name != ".."
        && !name.contains("/") && !name.contains("\\") && !name.contains("\0")
}

func copiedFileURL() -> URL? {
    if let s = pb.string(forType: .fileURL), let url = URL(string: s), url.isFileURL {
        return url
    }
    if let paths = pb.propertyList(forType: NSPasteboard.PasteboardType("NSFilenamesPboardType")) as? [String],
       let path = paths.first {
        return URL(fileURLWithPath: path)
    }
    let opts: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
    guard let urls = pb.readObjects(forClasses: [NSURL.self], options: opts) as? [URL] else { return nil }
    return urls.first { $0.isFileURL }
}

func packageFile(_ url: URL) -> Data? {
    let name = url.lastPathComponent
    guard safeName(name), let bytes = try? Data(contentsOf: url), bytes.count <= 32 * 1024 * 1024 else { return nil }
    var out = Data()
    let n = UInt16(name.utf8.count)
    out.append(UInt8(n >> 8))
    out.append(UInt8(n & 0xff))
    out.append(contentsOf: name.utf8)
    out.append(bytes)
    return out
}

func unpackFile(_ data: Data) -> (String, Data)? {
    guard data.count >= 2 else { return nil }
    let n = Int(data[0]) << 8 | Int(data[1])
    guard n > 0, data.count >= 2 + n else { return nil }
    guard let name = String(data: data.subdata(in: 2..<(2 + n)), encoding: .utf8), safeName(name) else { return nil }
    return (name, data.subdata(in: (2 + n)..<data.count))
}

func uniqueDest(dir: URL, name: String) -> URL {
    let fm = FileManager.default
    let first = dir.appendingPathComponent(name)
    if !fm.fileExists(atPath: first.path) { return first }
    let base = (name as NSString).deletingPathExtension
    let ext = (name as NSString).pathExtension
    for i in 2..<100 {
        let next = ext.isEmpty ? "\(base) (\(i))" : "\(base) (\(i)).\(ext)"
        let candidate = dir.appendingPathComponent(next)
        if !fm.fileExists(atPath: candidate.path) { return candidate }
    }
    return first
}

func hasImage() -> Bool {
    let types = pb.types ?? []
    return types.contains(.png) || types.contains(.tiff) || pb.data(forType: .png) != nil
}

func hasText() -> Bool {
    let types = pb.types ?? []
    return types.contains(.string) || pb.string(forType: .string) != nil
}

func pngData() -> Data? {
    if let png = pb.data(forType: .png) { return png }
    if let tiff = pb.data(forType: .tiff),
       let rep = NSBitmapImageRep(data: tiff),
       let png = rep.representation(using: .png, properties: [:]) {
        return png
    }
    return nil
}

switch args[1] {
case "info":
    let mime: String
    if copiedFileURL() != nil {
        mime = fileMime
    } else if hasImage() {
        mime = imageMime
    } else if hasText() {
        mime = textMime
    } else {
        mime = ""
    }
    print("\(pb.changeCount) \(mime)")
case "read":
    let mime = args.count > 2 ? args[2] : textMime
    if mime == fileMime {
        guard let url = copiedFileURL(), let packed = packageFile(url) else { exit(1) }
        FileHandle.standardOutput.write(packed)
    } else if mime.hasPrefix("image/") {
        guard let data = pngData() else { exit(1) }
        FileHandle.standardOutput.write(data)
    } else {
        guard let s = pb.string(forType: .string) else { exit(1) }
        FileHandle.standardOutput.write(Data(s.utf8))
    }
case "write":
    let mime = args.count > 2 ? args[2] : textMime
    let data = FileHandle.standardInput.readDataToEndOfFile()
    pb.clearContents()
    if mime == fileMime {
        guard let (name, bytes) = unpackFile(data) else { exit(1) }
        guard let downloads = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first else { exit(1) }
        try? FileManager.default.createDirectory(at: downloads, withIntermediateDirectories: true)
        let dest = uniqueDest(dir: downloads, name: name)
        do {
            try bytes.write(to: dest)
        } catch {
            fputs("clipboard-tool: \(error)\n", stderr)
            exit(1)
        }
        // Data, not writeObjects. writeObjects leaves a promise that dies
        // when this short-lived tool exits, so Finder paste sees nothing.
        pb.declareTypes([.fileURL, NSPasteboard.PasteboardType("NSFilenamesPboardType")], owner: nil)
        let urlString = dest.absoluteString
        if !pb.setString(urlString, forType: .fileURL) { exit(1) }
        if !pb.setPropertyList([dest.path], forType: NSPasteboard.PasteboardType("NSFilenamesPboardType")) { exit(1) }
        fputs("clipboard-tool: staged \(dest.path)\n", stderr)
    } else if mime.hasPrefix("image/") {
        if !pb.setData(data, forType: .png) { exit(1) }
    } else {
        guard let s = String(data: data, encoding: .utf8) else { exit(1) }
        if !pb.setString(s, forType: .string) { exit(1) }
    }
default:
    fputs("unknown command\n", stderr)
    exit(2)
}
