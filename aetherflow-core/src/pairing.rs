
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
}
