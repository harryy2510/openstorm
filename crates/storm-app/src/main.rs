use storm_app::Command;

fn main() {
    let path = match storm_app::parse_args(std::env::args_os().skip(1)) {
        Command::Version => {
            println!("openstorm {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Command::Open { path } => path,
    };

    let app = gpui_kit::application();
    app.on_reopen(storm_app::reopen);
    app.run(move |cx| {
        storm_app::init(cx);
        let window = storm_app::open(path, cx);
        cx.spawn(async move |cx| {
            if let Err(error) = window.await {
                eprintln!("openstorm: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}
