pub mod clipboard;
pub mod codec;
pub mod crypto;
pub mod liveness;
pub mod network;
pub mod pairing;
pub mod session;

pub use codec::AetherCodec;
pub use crypto::{fingerprint_of, CertManager};
pub use network::{AetherClient, AetherServer, Peer};
pub use pairing::PairManager;
pub use session::{local_platform, mouse_button_envelope, ExternalBridge, SessionRole};
