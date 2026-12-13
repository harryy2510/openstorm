use std::path::PathBuf;

fn main() {
    let version = env!("CARGO_PKG_VERSION");
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("openstorm {version}");
        return;
    }
    let path = std::env::args_os().nth(1).map(PathBuf::from);

    gpui_kit::application().run(move |cx| {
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
