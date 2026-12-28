use key_thock::ui::{self, Options};

const HELP: &str = "Key Thock: open the app without arguments.
  --simulate <keys per second> <seconds>   measure latency and CPU with made-up keys, silently
  --show-menu                              open the menu for three seconds after starting";

fn main() {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut number = || args.next().and_then(|a| a.parse::<f32>().ok()).filter(|v| *v > 0.0);
        match a.as_str() {
            "--show-menu" => options.show_menu = true,
            "--simulate" => match (number(), number()) {
                (Some(rate), Some(seconds)) => options.simulate = Some((rate, seconds)),
                _ => return eprintln!("{HELP}"),
            },
            _ => return eprintln!("{HELP}"),
        }
    }
    ui::run(options);
}
