fn main() {
    let version = env!("CARGO_PKG_VERSION");
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("openstorm {version}");
        return;
    }

    gpui_kit::application().run(|cx| {
        storm_app::init(cx);
        let window = storm_app::open_main_window(cx);
        cx.spawn(async move |cx| {
            if let Err(error) = window.await {
                eprintln!("openstorm: could not open a window: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}
