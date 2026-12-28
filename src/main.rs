use key_thock::engine::{Handle, Order, Shared};
use key_thock::pack::Pack;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let shared = Arc::new(Shared::default());
    shared.key_up_sounds.store(true, Relaxed);
    shared.sensitivity.store(0.5f32.to_bits(), Relaxed);
    let mut h = Handle::spawn(shared.clone());
    h.send(Order::Pack(Arc::new(Pack::open(std::path::Path::new(&args[2])).unwrap())));
    key_thock::simulate::run(&h, args[0].parse().unwrap(), args[1].parse().unwrap());
    h.quit();
}
