//! A no-op platform implementation used for development/testing on hosts
//! that are neither Wayland nor macOS (e.g. CI, or before drivers land).

use crate::{
    CaptureEvent, Clipboard, ClipboardChange, EventStream, InputCapture, InputInject, KeyState,
    MouseButton, MouseButtonState,
};
use anyhow::Result;
use async_trait::async_trait;
use futures::stream;

#[derive(Default)]
pub struct PlatformStub;

impl PlatformStub {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl InputInject for PlatformStub {
    async fn move_rel(&self, _dx: i32, _dy: i32) -> Result<()> {
        Ok(())
    }
    async fn mouse_button(&self, _button: MouseButton, _state: MouseButtonState) -> Result<()> {
        Ok(())
    }
    async fn scroll(&self, _dx: i32, _dy: i32) -> Result<()> {
        Ok(())
    }
    async fn key(&self, _hid_usage: u32, _state: KeyState) -> Result<()> {
        Ok(())
    }
    async fn release_all(&self) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl InputCapture for PlatformStub {
    async fn start(&self) -> Result<()> {
        Ok(())
    }
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
    fn event_stream(&self) -> EventStream<CaptureEvent> {
        Box::pin(stream::empty())
    }
}

#[async_trait]
impl Clipboard for PlatformStub {
    async fn watch(&self) -> Result<EventStream<ClipboardChange>> {
        Ok(Box::pin(stream::empty()))
    }
    async fn read(&self, _mime: &str) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    async fn write(&self, _mime: &str, _data: &[u8]) -> Result<()> {
        Ok(())
    }
}
