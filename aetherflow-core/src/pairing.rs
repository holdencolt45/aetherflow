
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::fs;

pub struct PairManager {
    data_dir: PathBuf,
}

impl PairManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    pub fn save_peer(&self, name: &str, fingerprint: &str) -> Result<()> {
        let peer_file = self.data_dir.join(format!("peer_{}.txt", name));
        fs::write(peer_file, fingerprint)?;
        Ok(())
    }

    pub fn get_peer_fingerprint(&self, name: &str) -> Result<String> {
        let peer_file = self.data_dir.join(format!("peer_{}.txt", name));
        fs::read_to_string(peer_file).context("Peer not found or not paired")
    }

    /// Fingerprints of every paired computer. Files that do not hold 64
    /// hex characters are skipped.
    pub fn paired_fingerprints(&self) -> Vec<[u8; 32]> {
        let Ok(entries) = fs::read_dir(&self.data_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with("peer_") && name.ends_with(".txt")
            })
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .filter_map(|text| {
                let bytes = hex::decode(text.trim()).ok()?;
                bytes.try_into().ok()
            })
            .collect()
    }
}
