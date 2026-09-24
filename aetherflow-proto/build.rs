
fn main() {
    prost_build::compile_protos(&["proto/aetherflow.proto"], &["proto/"]).unwrap();
}
