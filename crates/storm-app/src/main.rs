fn main() {
    let version = env!("CARGO_PKG_VERSION");
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!("openstorm {version}");
        return;
    }
    eprintln!("openstorm {version}: the native window arrives in task T1 (see TASKS.md)");
}
