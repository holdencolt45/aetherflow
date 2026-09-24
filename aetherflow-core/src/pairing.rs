
use anyhow::{Context, Result};
use sha2::{Sha256, Digest};
use std::path::PathBuf;
use std::fs;

pub struct PairManager {
    data_dir: PathBuf,
}

impl PairManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    pub fn generate_fingerprint(cert_pem: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(cert_pem);
        let hash = hasher.finalize();
        
        // Convert hash to 6 words (e.g. "apple banana cherry...")
        Self::hash_to_words(&hash)
    }

    fn hash_to_words(hash: &[u8]) -> String {
        // Simple implementation: map 6 chunks of hash to a word-list
        // In production, use a proper BIP39-style wordlist
        let words = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet"];
        let mut result = Vec::new();
        for i in 0..6 {
            let idx = (hash[i] as usize) % words.len();
            result.push(words[idx]);
        }
        result.join("-")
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
