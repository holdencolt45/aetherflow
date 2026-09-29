
class Aetherflow < Formula
  desc "High performance software KVM"
  homepage "https://github.com/your-repo/aetherflow"
  url "https://github.com/your-repo/aetherflow/releases/download/v0.1.0/aetherflow-aarch64-apple-darwin.tar.xz"
  sha256 "REPLACE_WITH_ACTUAL_SHA256"
  license "GPL-2.0"

  def install
    bin.install "aetherflow"
    # NSPasteboard helper, found beside the binary; needed for image clipboard.
    bin.install "clipboard-tool"
    # Create the LaunchAgent for background service
    (libexec.parent + "Library/LaunchAgents").mkpath
    (libexec.parent + "Library/LaunchAgents").install "com.aetherflow.daemon.plist"
  end

  def service_start
    system "#{libexec}/launchctl", "load", "-w", "#{libexec}/Library/LaunchAgents/com.aetherflow.daemon.plist"
  end

  def service_stop
    system "#{libexec}/launchctl", "unload", "#{libexec}/Library/LaunchAgents/com.aetherflow.daemon.plist"
  end
end
