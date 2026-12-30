use std::io::Write;

fn main() {
    println!("cargo:rerun-if-env-changed=KERNEL_IMAGE_BYTES");
    let bytes: u64 = std::env::var("KERNEL_IMAGE_BYTES")
        .expect("KERNEL_IMAGE_BYTES must be set to the linked kernel image extent")
        .parse()
        .expect("KERNEL_IMAGE_BYTES must be an integer");
    assert!(bytes > 0, "KERNEL_IMAGE_BYTES must be positive");
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
    let path = std::path::Path::new(&out_dir).join("kernel_image_bytes.rs");
    let mut file = std::fs::File::create(path).expect("create generated constant");
    writeln!(file, "pub const KERNEL_IMAGE_BYTES: usize = {bytes}usize;").unwrap();
}
