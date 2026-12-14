//! Which input devices are attached, from `/proc/bus/input/devices`, which
//! anyone can read (the device nodes themselves need permission).

use aetherflow_platform::keyboards::Detected;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputNode {
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    pub phys: String,
    pub handlers: Vec<String>,
}

impl InputNode {
    pub fn is_keyboard(&self) -> bool {
        self.handlers.iter().any(|h| h == "kbd")
    }

    pub fn event_path(&self) -> Option<PathBuf> {
        self.handlers
            .iter()
            .find(|h| h.starts_with("event"))
            .map(|h| PathBuf::from("/dev/input").join(h))
    }

    /// The USB interface number, from a `Phys` such as
    /// `usb-0000:0d:00.0-9/input1`. Not known for Bluetooth keyboards.
    pub fn interface(&self) -> Option<u8> {
        let (head, tail) = self.phys.rsplit_once("/input")?;
        if !head.starts_with("usb-") {
            return None;
        }
        tail.parse().ok()
    }

    pub fn detected(&self) -> Detected {
        Detected { vendor: self.vendor, product: self.product, name: self.name.clone() }
    }
}

fn hex16(s: &str) -> u16 {
    u16::from_str_radix(s, 16).unwrap_or(0)
}

/// Parse the text of `/proc/bus/input/devices`.
pub fn parse_devices(text: &str) -> Vec<InputNode> {
    let mut nodes = Vec::new();
    for block in text.split("\n\n") {
        let mut node = InputNode::default();
        let mut any = false;
        for line in block.lines() {
            let Some((tag, rest)) = line.split_once(": ") else { continue };
            match tag {
                "I" => {
                    for field in rest.split_whitespace() {
                        if let Some(v) = field.strip_prefix("Vendor=") {
                            node.vendor = hex16(v);
                        } else if let Some(p) = field.strip_prefix("Product=") {
                            node.product = hex16(p);
                        }
                    }
                    any = true;
                }
                "N" => {
                    node.name = rest
                        .strip_prefix("Name=")
                        .unwrap_or(rest)
                        .trim_matches('"')
                        .to_string();
                }
                "P" => node.phys = rest.strip_prefix("Phys=").unwrap_or(rest).to_string(),
                "H" => {
                    node.handlers = rest
                        .strip_prefix("Handlers=")
                        .unwrap_or(rest)
                        .split_whitespace()
                        .map(String::from)
                        .collect();
                }
                _ => {}
            }
        }
        if any {
            nodes.push(node);
        }
    }
    nodes
}

pub(crate) fn read_nodes() -> Vec<InputNode> {
    std::fs::read_to_string("/proc/bus/input/devices")
        .map(|t| parse_devices(&t))
        .unwrap_or_default()
}

/// Keyboards attached to this computer, one per vendor and product, for the
/// keyboard picker. AetherFlow's own virtual devices and devices without a
/// vendor (power buttons, lid switches) are left out.
pub fn detected_keyboards() -> Vec<Detected> {
    keyboards_in(&read_nodes())
}

fn keyboards_in(nodes: &[InputNode]) -> Vec<Detected> {
    let mut out: Vec<Detected> = Vec::new();
    for n in nodes.iter().filter(|n| n.is_keyboard() && n.vendor != 0) {
        if n.name.starts_with("AetherFlow") {
            continue;
        }
        match out.iter_mut().find(|d| d.vendor == n.vendor && d.product == n.product) {
            // One device shows up once per interface, each with a longer name.
            Some(d) if n.name.len() < d.name.len() => d.name = n.name.clone(),
            Some(_) => {}
            None => out.push(n.detected()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"I: Bus=0019 Product=0001 Vendor=0000 Version=0000
N: Name="Power Button"
P: Phys=PNP0C0C/button/input0
H: Handlers=kbd event0

I: Bus=0003 Vendor=046d Product=c33f Version=0111
N: Name="Logitech G815 RGB MECHANICAL GAMING KEYBOARD"
P: Phys=usb-0000:0d:00.0-9/input0
H: Handlers=sysrq kbd leds event11

I: Bus=0003 Vendor=046d Product=c33f Version=0111
N: Name="Logitech G815 RGB MECHANICAL GAMING KEYBOARD Keyboard"
P: Phys=usb-0000:0d:00.0-9/input1
H: Handlers=sysrq kbd event12

I: Bus=0003 Vendor=046d Product=c33f Version=0111
N: Name="Logitech G815 RGB MECHANICAL GAMING KEYBOARD Mouse"
P: Phys=usb-0000:0d:00.0-9/input1
H: Handlers=mouse3 event13

I: Bus=0003 Vendor=1234 Product=5678 Version=0001
N: Name="AetherFlow virtual keyboard"
P: Phys=
H: Handlers=sysrq kbd event30
"#;

    #[test]
    fn parses_every_device() {
        let nodes = parse_devices(SAMPLE);
        assert_eq!(nodes.len(), 5);
        assert_eq!(nodes[1].vendor, 0x046d);
        assert_eq!(nodes[1].product, 0xc33f);
        assert_eq!(nodes[2].name, "Logitech G815 RGB MECHANICAL GAMING KEYBOARD Keyboard");
        assert_eq!(nodes[2].event_path().unwrap().to_str(), Some("/dev/input/event12"));
    }

    #[test]
    fn reads_the_usb_interface_number() {
        let nodes = parse_devices(SAMPLE);
        assert_eq!(nodes[1].interface(), Some(0));
        assert_eq!(nodes[2].interface(), Some(1));
        assert_eq!(nodes[0].interface(), None); // not USB
    }

    #[test]
    fn a_mouse_node_is_not_a_keyboard() {
        let nodes = parse_devices(SAMPLE);
        assert!(nodes[2].is_keyboard());
        assert!(!nodes[3].is_keyboard());
    }

    #[test]
    fn one_entry_per_keyboard_with_the_shortest_name() {
        let kbs = keyboards_in(&parse_devices(SAMPLE));
        assert_eq!(kbs.len(), 1, "{kbs:?}");
        assert_eq!(kbs[0].name, "Logitech G815 RGB MECHANICAL GAMING KEYBOARD");
        assert_eq!((kbs[0].vendor, kbs[0].product), (0x046d, 0xc33f));
    }
}
