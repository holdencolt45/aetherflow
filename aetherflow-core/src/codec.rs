//! Length-prefixed Protobuf framing codec for AetherFlow's TLS streams.

use aetherflow_proto::v1::Envelope;
use bytes::{Buf, BufMut, BytesMut};
use prost::Message;
use tokio_util::codec::{Decoder, Encoder};

const MAX_FRAME_LEN: usize = 64 * 1024 * 1024; // 64 MiB safety cap

/// Frames `Envelope` messages as `[4-byte big-endian length][protobuf bytes]`.
pub struct AetherCodec;

impl Decoder for AetherCodec {
    type Item = Envelope;
    type Error = anyhow::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if src.len() < 4 {
            return Ok(None);
        }

        let len = u32::from_be_bytes(src[..4].try_into().unwrap()) as usize;
        if len > MAX_FRAME_LEN {
            anyhow::bail!("frame length {len} exceeds max {MAX_FRAME_LEN}");
        }

        if src.len() < 4 + len {
            src.reserve(4 + len - src.len());
            return Ok(None);
        }

        src.advance(4);
        let payload = src.split_to(len);
        let envelope = Envelope::decode(payload.freeze())?;
        Ok(Some(envelope))
    }
}

impl Encoder<Envelope> for AetherCodec {
    type Error = anyhow::Error;

    fn encode(&mut self, item: Envelope, dst: &mut BytesMut) -> Result<(), Self::Error> {
        let len = item.encoded_len();
        dst.reserve(4 + len);
        dst.put_u32(len as u32);
        item.encode(dst)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherflow_proto::v1::{envelope::Msg, Hello};

    #[test]
    fn round_trips_a_hello_message() {
        let mut codec = AetherCodec;
        let mut buf = BytesMut::new();

        let envelope = Envelope {
            msg: Some(Msg::Hello(Hello {
                protocol_version: 1,
                screen_name: "mac".into(),
                width: 1920,
                height: 1080,
                stream_id: 0,
                platform: "macos".into(),
                keyboard_layout: String::new(),
                displays: vec![aetherflow_proto::v1::Display {
                    name: "Studio Display".into(),
                    x: -2560,
                    y: 0,
                    width: 2560,
                    height: 1440,
                    primary: true,
                }],
                edge: "right".into(),
            })),
        };

        codec.encode(envelope.clone(), &mut buf).unwrap();
        let decoded = codec.decode(&mut buf).unwrap().unwrap();
        assert_eq!(decoded, envelope);
    }

    #[test]
    fn returns_none_on_incomplete_frame() {
        let mut codec = AetherCodec;
        let mut buf = BytesMut::from(&[0u8, 0, 0, 10][..]); // says 10 bytes follow, none do
        assert!(codec.decode(&mut buf).unwrap().is_none());
    }
}
