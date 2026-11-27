//! Opens the Matrix VAIO driver and reports its version (no streaming).
fn main() {
    match nm_audio::vaio::Driver::open() {
        Ok(d) => println!("opened, version 0x{:08x}", d.version),
        Err(e) => println!("open failed: {e}"),
    }
}
