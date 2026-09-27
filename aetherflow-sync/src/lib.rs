//! Shared-folder sync engine.
//!
//! Watches a local directory tree, maintains a content-hash manifest, and
//! reconciles differences with a peer's manifest over the network via
//! `aetherflow_core::session::ExternalBridge` -- bidirectional, and safe
//! to run alongside input relay and clipboard sync on the same connection
//! (file-sync envelopes are demultiplexed by `aetherflow-core::session`
//! before reaching here; this crate never touches the TLS stream itself,
//! matching the existing platform-agnostic crate split).
//!
//! Protocol, at a glance:
//!  - On connect, each side sends a `Manifest` of every file it currently
//!    has (path, blake3 hash, size, mtime). Comparing manifests, each
//!    side requests (`FileRequest`) any path where the peer's copy is
//!    different *and* newer (last-write-wins by mtime -- see below).
//!  - The owning side streams the file back in `FileChunk`s; the
//!    receiving side writes to a temp file and renames it into place
//!    atomically once the transfer completes.
//!  - A live local file-watcher (via `notify`) re-announces changes as
//!    `FileOffer` (so the peer can pull it) while connected, and
//!    forwards deletions as `FileDelete`.
//!
//! Conflict policy is last-write-wins by mtime (documented, not silent):
//! if both sides changed the same path since the last sync, whichever
//! mtime is newer wins and the loser is overwritten without a backup.
//! This matches what most consumer sync tools do by default and is
//! simple enough to reason about; a real conflict-copy strategy (e.g.
//! `file (conflicted copy).txt`) is a reasonable future improvement but
//! out of scope here.
//!
//! Deletion propagation is live-only: the initial `Manifest` reflects
//! only files present at connect time (no tombstone log), so a file
//! deleted on one side while the other was offline will NOT be deleted
//! there on reconnect -- only `FileDelete` events observed while both
//! sides are actively connected propagate. Documented limitation, not a
//! bug: a persistent tombstone log is real added complexity for a
//! feature (offline-delete-propagation) that a KVM+clipboard+folder-share
//! tool's primary use case doesn't need on day one.

use aetherflow_core::ExternalBridge;
use aetherflow_proto::v1::{
    envelope::Msg, Envelope, FileChunk, FileDelete, FileOffer, FileRequest, Manifest,
    ManifestEntry,
};
use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Files larger than this are split into chunks so a big transfer doesn't
/// produce a single multi-hundred-MB protobuf frame (the codec caps
/// frames at 64 MiB; stay well under that with margin for framing
/// overhead, and so other envelope types sharing the connection -- input,
/// clipboard -- aren't starved for too long between chunks).
const FILE_CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB

/// BLAKE3 hash of a file's contents, used to detect changes without
/// relying on mtimes alone.
pub fn hash_file(path: &Path) -> Result<[u8; 32]> {
    let bytes = std::fs::read(path)?;
    Ok(*blake3::hash(&bytes).as_bytes())
}

/// One entry in the in-memory manifest kept for the synced directory.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEntry {
    hash: [u8; 32],
    size: u64,
    mtime: i64,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_mtime(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or_else(now_unix)
}

/// Builds the current on-disk manifest by walking `root`. Symlinks are
/// skipped (following them could escape the shared directory and sync
/// something the user never intended to share).
fn scan_directory(root: &Path) -> HashMap<String, FileEntry> {
    let mut entries = HashMap::new();
    for dir_entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !dir_entry.file_type().is_file() {
            continue;
        }
        let path = dir_entry.path();
        let Some(rel) = to_rel_path(root, path) else {
            continue;
        };
        let metadata = match dir_entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                warn!("sync: failed to stat {}: {e}", path.display());
                continue;
            }
        };
        let hash = match hash_file(path) {
            Ok(h) => h,
            Err(e) => {
                warn!("sync: failed to hash {}: {e}", path.display());
                continue;
            }
        };
        entries.insert(
            rel,
            FileEntry {
                hash,
                size: metadata.len(),
                mtime: file_mtime(&metadata),
            },
        );
    }
    entries
}

fn to_rel_path(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
}

/// Turns a `root`-relative path string from a wire message back into a
/// real, contained path under `root`. Rejects absolute paths and `..`
/// segments so a malicious or buggy peer can never write outside the
/// shared directory (path traversal) -- this is the one place untrusted
/// path strings from the network become real filesystem paths, so it's
/// worth being paranoid here specifically.
fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        anyhow::bail!("rejecting absolute path from peer: {rel}");
    }
    for component in rel_path.components() {
        use std::path::Component;
        match component {
            Component::Normal(_) | Component::CurDir => {}
            other => anyhow::bail!("rejecting unsafe path component {other:?} in {rel}"),
        }
    }
    Ok(root.join(rel_path))
}

/// Temp-file path used for an atomic write-then-rename into `full_path`.
/// Appends to the *whole* file name rather than using `with_extension`
/// (which replaces the existing extension) -- two concurrently-syncing
/// files that share a stem but differ only in extension, e.g.
/// "photo.jpg" and "photo.png", would otherwise both resolve to the same
/// temp path and race on the same file.
fn tmp_path_for(full_path: &Path) -> PathBuf {
    let tmp_name = format!(
        "{}.aetherflow-tmp-{}",
        full_path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    );
    full_path.with_file_name(tmp_name)
}

fn manifest_entry_to_local(e: &ManifestEntry) -> Option<([u8; 32], i64)> {
    let hash: [u8; 32] = e.hash.as_slice().try_into().ok()?;
    Some((hash, e.mtime))
}

/// Shared state for one connection's file sync: the local manifest, plus
/// bookkeeping for in-flight incoming transfers. `Mutex`-protected
/// because the file-watcher thread and the envelope-handling loop both
/// touch it from different execution contexts.
struct SyncState {
    root: PathBuf,
    manifest: Mutex<HashMap<String, FileEntry>>,
    /// Accumulates chunk payloads for in-flight incoming transfers, keyed
    /// by path.
    recv_buffers: Mutex<HashMap<String, Vec<u8>>>,
    /// Paths currently being written as the direct result of an incoming
    /// transfer. Checked by the watcher's change handler so writing
    /// synced content doesn't get re-detected as a local change and
    /// echoed straight back to the peer we just received it from.
    applying_remote: Mutex<std::collections::HashSet<String>>,
}

/// Spawns the file-sync engine for `root` as a background task, and
/// returns the `ExternalBridge` to hand to `aetherflow_core::Peer::run_session`
/// (or `AetherServer`/`AetherClient`). The engine runs until its bridge
/// channels close, i.e. until the network session itself ends.
pub fn spawn_file_sync(root: PathBuf) -> (ExternalBridge, tokio::task::JoinHandle<Result<()>>) {
    // Envelopes arriving from the peer (file-sync-related only, already
    // filtered by aetherflow-core::session) land in net_to_sync_rx.
    let (net_to_sync_tx, net_to_sync_rx) = mpsc::unbounded_channel::<Envelope>();
    // Envelopes we want to send land in sync_to_net_tx; the session's
    // writer pump forwards them from sync_to_net_rx onto the wire.
    let (sync_to_net_tx, sync_to_net_rx) = mpsc::unbounded_channel::<Envelope>();

    let bridge = ExternalBridge {
        to_engine: net_to_sync_tx,
        from_engine: sync_to_net_rx,
    };

    let handle = tokio::spawn(run_file_sync(root, net_to_sync_rx, sync_to_net_tx));
    (bridge, handle)
}

/// The engine's main loop: initial manifest exchange, then reacts to
/// both incoming network envelopes and live local filesystem changes
/// until `incoming` closes (the network session ended).
async fn run_file_sync(
    root: PathBuf,
    mut incoming: mpsc::UnboundedReceiver<Envelope>,
    outgoing: mpsc::UnboundedSender<Envelope>,
) -> Result<()> {
    if !root.is_dir() {
        anyhow::bail!("sync root {} is not a directory", root.display());
    }

    let initial_manifest = scan_directory(&root);
    info!(
        "file sync: watching {} ({} file(s) initially)",
        root.display(),
        initial_manifest.len()
    );

    let state = Arc::new(SyncState {
        root: root.clone(),
        manifest: Mutex::new(initial_manifest.clone()),
        recv_buffers: Mutex::new(HashMap::new()),
        applying_remote: Mutex::new(std::collections::HashSet::new()),
    });

    // Announce what we have so the peer can diff against it.
    let entries = initial_manifest
        .iter()
        .map(|(path, e)| ManifestEntry {
            path: path.clone(),
            hash: e.hash.to_vec(),
            size: e.size,
            mtime: e.mtime,
            deleted: false,
        })
        .collect();
    let _ = outgoing.send(Envelope {
        msg: Some(Msg::Manifest(Manifest { entries })),
    });

    // Local filesystem watcher: notify's callback runs on its own thread,
    // so bridge it into this async loop via a plain mpsc channel and a
    // forwarding task.
    let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<Event>();
    let mut watcher = match RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                let _ = fs_tx.send(event);
            }
        },
        notify::Config::default(),
    ) {
        Ok(w) => w,
        Err(e) => {
            warn!("file sync: failed to create filesystem watcher: {e}, live change detection disabled");
            // Still useful for the one-shot initial sync even without
            // live updates, so don't bail out entirely.
            return run_reader_only(state, incoming, outgoing).await;
        }
    };
    if let Err(e) = watcher.watch(&root, RecursiveMode::Recursive) {
        warn!("file sync: failed to watch {}: {e}", root.display());
    }

    loop {
        tokio::select! {
            msg = incoming.recv() => {
                let Some(envelope) = msg else { break; }; // network session ended
                handle_incoming(envelope, &state, &outgoing).await;
            }
            event = fs_rx.recv() => {
                let Some(event) = event else { continue; };
                handle_fs_event(event, &state, &outgoing);
            }
        }
    }

    // Keep the watcher alive for the duration of the loop above; drop it
    // explicitly here so its lifetime is obvious rather than implicit.
    drop(watcher);
    Ok(())
}

/// Fallback path used only if the OS-level watcher couldn't be created
/// (e.g. inotify instance limit reached) -- still serves/receives files
/// via the network loop, just without live local-change detection.
async fn run_reader_only(
    state: Arc<SyncState>,
    mut incoming: mpsc::UnboundedReceiver<Envelope>,
    outgoing: mpsc::UnboundedSender<Envelope>,
) -> Result<()> {
    while let Some(envelope) = incoming.recv().await {
        handle_incoming(envelope, &state, &outgoing).await;
    }
    Ok(())
}

async fn handle_incoming(envelope: Envelope, state: &Arc<SyncState>, outgoing: &mpsc::UnboundedSender<Envelope>) {
    match envelope.msg {
        Some(Msg::Manifest(Manifest { entries })) => {
            handle_peer_manifest(entries, state, outgoing);
        }
        Some(Msg::FileOffer(FileOffer { path, hash, size, mtime })) => {
            handle_file_offer(path, hash, size, mtime, state, outgoing);
        }
        Some(Msg::FileRequest(FileRequest { path })) => {
            handle_file_request(path, state, outgoing).await;
        }
        Some(Msg::FileChunk(chunk)) => {
            handle_file_chunk(chunk, state).await;
        }
        Some(Msg::FileDelete(FileDelete { path })) => {
            handle_file_delete(path, state);
        }
        Some(Msg::FileRename(rename)) => {
            handle_file_rename(rename.from, rename.to, state);
        }
        _ => {}
    }
}

/// Compares the peer's manifest against ours. For each peer entry we're
/// missing, or where the hash differs and the peer's copy is newer
/// (last-write-wins), request it. We don't proactively push our own
/// extra/newer files here -- the peer runs the same comparison on the
/// `Manifest` we already sent it, and will request from us in turn.
fn handle_peer_manifest(entries: Vec<ManifestEntry>, state: &Arc<SyncState>, outgoing: &mpsc::UnboundedSender<Envelope>) {
    let manifest = state.manifest.lock().unwrap();
    let mut to_request = Vec::new();
    for entry in &entries {
        let Some((peer_hash, peer_mtime)) = manifest_entry_to_local(entry) else {
            continue;
        };
        match manifest.get(&entry.path) {
            None => to_request.push(entry.path.clone()),
            Some(local) if local.hash != peer_hash && peer_mtime > local.mtime => {
                to_request.push(entry.path.clone());
            }
            _ => {}
        }
    }
    drop(manifest);

    debug!("file sync: peer manifest has {} entries, requesting {} file(s)", entries.len(), to_request.len());
    for path in to_request {
        let _ = outgoing.send(Envelope {
            msg: Some(Msg::FileRequest(FileRequest { path })),
        });
    }
}

fn handle_file_offer(path: String, hash: Vec<u8>, _size: u64, mtime: i64, state: &Arc<SyncState>, outgoing: &mpsc::UnboundedSender<Envelope>) {
    let Ok(hash): Result<[u8; 32], _> = hash.as_slice().try_into() else {
        return;
    };
    let manifest = state.manifest.lock().unwrap();
    let should_request = match manifest.get(&path) {
        None => true,
        Some(local) => local.hash != hash && mtime > local.mtime,
    };
    drop(manifest);

    if should_request {
        debug!("file sync: requesting offered file {path}");
        let _ = outgoing.send(Envelope {
            msg: Some(Msg::FileRequest(FileRequest { path })),
        });
    }
}

async fn handle_file_request(path: String, state: &Arc<SyncState>, outgoing: &mpsc::UnboundedSender<Envelope>) {
    let full_path = match safe_join(&state.root, &path) {
        Ok(p) => p,
        Err(e) => {
            warn!("file sync: refusing file request: {e}");
            return;
        }
    };
    let data = match tokio::fs::read(&full_path).await {
        Ok(d) => d,
        Err(e) => {
            debug!("file sync: request for {path} failed to read: {e}");
            return;
        }
    };

    if data.is_empty() {
        let _ = outgoing.send(Envelope {
            msg: Some(Msg::FileChunk(FileChunk { path, seq: 0, data: Vec::new(), last: true })),
        });
        return;
    }

    let chunks: Vec<&[u8]> = data.chunks(FILE_CHUNK_SIZE).collect();
    let total = chunks.len();
    for (seq, chunk) in chunks.into_iter().enumerate() {
        let envelope = Envelope {
            msg: Some(Msg::FileChunk(FileChunk {
                path: path.clone(),
                seq: seq as u32,
                data: chunk.to_vec(),
                last: seq + 1 == total,
            })),
        };
        if outgoing.send(envelope).is_err() {
            break;
        }
    }
    debug!("file sync: sent {} ({} bytes in {total} chunk(s))", path, data.len());
}

async fn handle_file_chunk(chunk: FileChunk, state: &Arc<SyncState>) {
    let FileChunk { path, data, last, .. } = chunk;

    {
        let mut buffers = state.recv_buffers.lock().unwrap();
        buffers.entry(path.clone()).or_default().extend_from_slice(&data);
    }
    if !last {
        return;
    }

    let full = {
        let mut buffers = state.recv_buffers.lock().unwrap();
        buffers.remove(&path).unwrap_or_default()
    };

    let full_path = match safe_join(&state.root, &path) {
        Ok(p) => p,
        Err(e) => {
            warn!("file sync: refusing to write received file: {e}");
            return;
        }
    };

    // Mark this path as "we're about to write it ourselves" *before*
    // writing, so the watcher's change-detected handler skips
    // re-announcing it as a local change straight back to the peer.
    state.applying_remote.lock().unwrap().insert(path.clone());

    if let Some(parent) = full_path.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            warn!("file sync: failed to create parent dir for {path}: {e}");
            state.applying_remote.lock().unwrap().remove(&path);
            return;
        }
    }

    // Write to a temp file in the same directory, then rename into
    // place -- atomic on the same filesystem, so a reader never sees a
    // partially-written file, and a crash mid-transfer never corrupts
    // the previous good version.
    let tmp_path = tmp_path_for(&full_path);
    let write_result = tokio::fs::write(&tmp_path, &full)
        .await
        .and_then(|_| std::fs::rename(&tmp_path, &full_path));

    match write_result {
        Ok(()) => {
            let hash = *blake3::hash(&full).as_bytes();
            let mtime = std::fs::metadata(&full_path)
                .map(|m| file_mtime(&m))
                .unwrap_or_else(|_| now_unix());
            state.manifest.lock().unwrap().insert(
                path.clone(),
                FileEntry { hash, size: full.len() as u64, mtime },
            );
            debug!("file sync: wrote {} ({} bytes)", path, full.len());
        }
        Err(e) => {
            warn!("file sync: failed to write received file {path}: {e}");
            let _ = std::fs::remove_file(&tmp_path);
        }
    }

    state.applying_remote.lock().unwrap().remove(&path);
}

fn handle_file_delete(path: String, state: &Arc<SyncState>) {
    let Ok(full_path) = safe_join(&state.root, &path) else {
        return;
    };
    state.applying_remote.lock().unwrap().insert(path.clone());
    if full_path.is_file() {
        if let Err(e) = std::fs::remove_file(&full_path) {
            warn!("file sync: failed to delete {path}: {e}");
        } else {
            debug!("file sync: deleted {path} (peer request)");
        }
    }
    state.manifest.lock().unwrap().remove(&path);
    state.applying_remote.lock().unwrap().remove(&path);
}

fn handle_file_rename(from: String, to: String, state: &Arc<SyncState>) {
    let (Ok(from_path), Ok(to_path)) = (safe_join(&state.root, &from), safe_join(&state.root, &to)) else {
        return;
    };
    state.applying_remote.lock().unwrap().insert(from.clone());
    state.applying_remote.lock().unwrap().insert(to.clone());
    if from_path.is_file() {
        if let Some(parent) = to_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::rename(&from_path, &to_path) {
            warn!("file sync: failed to rename {from} -> {to}: {e}");
        } else {
            let mut manifest = state.manifest.lock().unwrap();
            if let Some(entry) = manifest.remove(&from) {
                manifest.insert(to.clone(), entry);
            }
            debug!("file sync: renamed {from} -> {to} (peer request)");
        }
    }
    state.applying_remote.lock().unwrap().remove(&from);
    state.applying_remote.lock().unwrap().remove(&to);
}

/// Reacts to a local filesystem change: re-hashes the affected file and
/// announces it (`FileOffer`) if it genuinely changed, or announces a
/// `FileDelete` if it's gone. Skips paths currently being written as the
/// direct result of an incoming transfer, to avoid echoing synced
/// content straight back to the peer that just sent it.
fn handle_fs_event(event: Event, state: &Arc<SyncState>, outgoing: &mpsc::UnboundedSender<Envelope>) {
    for path in event.paths {
        let Some(rel) = to_rel_path(&state.root, &path) else {
            continue;
        };
        if state.applying_remote.lock().unwrap().contains(&rel) {
            continue;
        }

        match event.kind {
            EventKind::Remove(_) => {
                let existed = state.manifest.lock().unwrap().remove(&rel).is_some();
                if existed {
                    debug!("file sync: local delete detected: {rel}");
                    let _ = outgoing.send(Envelope {
                        msg: Some(Msg::FileDelete(FileDelete { path: rel })),
                    });
                }
            }
            EventKind::Create(_) | EventKind::Modify(_) => {
                if !path.is_file() {
                    continue; // directory create/modify, or already gone
                }
                let Ok(metadata) = std::fs::metadata(&path) else { continue };
                let Ok(hash) = hash_file(&path) else { continue };
                let mtime = file_mtime(&metadata);

                let changed = {
                    let mut manifest = state.manifest.lock().unwrap();
                    let changed = manifest.get(&rel).map(|e| e.hash != hash).unwrap_or(true);
                    if changed {
                        manifest.insert(rel.clone(), FileEntry { hash, size: metadata.len(), mtime });
                    }
                    changed
                };

                if changed {
                    debug!("file sync: local change detected: {rel}");
                    let _ = outgoing.send(Envelope {
                        msg: Some(Msg::FileOffer(FileOffer {
                            path: rel,
                            hash: hash.to_vec(),
                            size: metadata.len(),
                            mtime,
                        })),
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_stable_and_content_sensitive() {
        let dir = std::env::temp_dir().join(format!("aetherflow-sync-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("a.txt");
        let file_b = dir.join("b.txt");

        std::fs::write(&file_a, b"hello").unwrap();
        std::fs::write(&file_b, b"hello").unwrap();
        assert_eq!(hash_file(&file_a).unwrap(), hash_file(&file_b).unwrap());

        std::fs::write(&file_b, b"world").unwrap();
        assert_ne!(hash_file(&file_a).unwrap(), hash_file(&file_b).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tmp_path_differs_for_same_stem_different_extension() {
        let root = Path::new("/tmp/aetherflow-shared");
        let jpg_tmp = tmp_path_for(&root.join("photo.jpg"));
        let png_tmp = tmp_path_for(&root.join("photo.png"));
        assert_ne!(jpg_tmp, png_tmp, "concurrent transfers of photo.jpg and photo.png must not share a temp path");
        assert_eq!(jpg_tmp.parent(), Some(root));
    }

    #[test]
    fn safe_join_rejects_path_traversal() {
        let root = Path::new("/tmp/aetherflow-shared");
        assert!(safe_join(root, "notes.txt").is_ok());
        assert!(safe_join(root, "subdir/notes.txt").is_ok());
        assert!(safe_join(root, "../../etc/passwd").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
    }

    #[test]
    fn scan_directory_finds_files_and_computes_hashes() {
        let dir = std::env::temp_dir().join(format!("aetherflow-sync-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("top.txt"), b"top-level").unwrap();
        std::fs::write(dir.join("sub/nested.txt"), b"nested").unwrap();

        let manifest = scan_directory(&dir);
        assert_eq!(manifest.len(), 2);
        assert!(manifest.contains_key("top.txt"));
        assert!(manifest.contains_key("sub/nested.txt"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
