use storm_app::Command;

fn main() {
    storm_app::perf::phase("main");
    let path = match storm_app::parse_args(std::env::args_os().skip(1)) {
        Command::Version => {
            println!("openstorm {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Command::Open { path } => path,
    };

    if std::env::var(storm_app::perf::ENV).as_deref() == Ok("analysis") {
        storm_app::perf::run_analysis(path.as_deref());
        return;
    }

    let app = gpui_kit::application();
    storm_app::perf::phase("platform");
    app.on_reopen(storm_app::reopen);
    app.run(move |cx| {
        storm_app::perf::phase("run");
        storm_app::init(cx);
        storm_app::perf::phase("init");
        let mode = std::env::var(storm_app::perf::ENV);
        if mode.as_deref() == Ok("projects") {
            storm_app::perf::run_projects(path, cx);
            cx.activate(true);
            return;
        }
        let lint = match mode.as_deref() {
            Ok("packaged_lint") => Some(false),
            Ok("packaged_lint_failure") => Some(true),
            _ => None,
        };
        let window = storm_app::open(path, cx);
        let perf = storm_app::perf::Session::from_env();
        cx.spawn(async move |cx| match window.await {
            Ok(window) => {
                if let Some(missing) = lint {
                    storm_app::perf::run_packaged_lint(window, missing, cx).await;
                } else if let Some(session) = perf {
                    cx.update(|cx| storm_app::perf::run(session, window, cx));
                }
            }
            Err(error) => {
                eprintln!("openstorm: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}
