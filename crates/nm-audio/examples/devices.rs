//! Lists ASIO drivers and WASAPI endpoints.
fn main() {
    for d in nm_audio::asio::list() {
        println!("ASIO  {:<40} {} {}", d.name, d.clsid.to_braced(), d.dll.display());
    }
    for e in nm_audio::wasapi::list() {
        println!("WDM {} {:<60} {} ch @ {} Hz", if e.capture { "in " } else { "out" }, e.name, e.channels, e.mix_rate);
    }
}
