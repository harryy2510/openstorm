
#[cfg(test)]
#[gpui_kit::test]
async fn isolated_worker_prefix(cx: &mut gpui_kit::TestAppContext) {
    use std::io::Write;
    let root = PathBuf::from(std::env::var_os("PREFIX_ROOT").unwrap());
    let paths = (0..50_000).map(|i| PathBuf::from(format!(
        "packages/pkg{}/src/feature{}/Component{i}.tsx", i % 40, i % 250
    )));
    let files = storm_search::FileIndex::from_relative_paths(paths).snapshot();
    assert_eq!(files.len(), EXPECTED_FILES);
    let mut log = std::fs::File::create_new(std::env::var_os("PREFIX_LOG").unwrap()).unwrap();
    let worker = cx.background_executor.clone();
    let samples = measure(&cx.background_executor, Session::FindInFiles, root, files,
                          Duration::ZERO, move |line| {
        assert!(!worker.is_main_thread());
        writeln!(log, "{line}").unwrap();
    }).await.unwrap();
    assert_eq!(samples.len(), 1);
    std::fs::File::create_new(std::env::var_os("PREFIX_SAMPLE").unwrap()).unwrap()
        .write_all(samples[0].to_string().as_bytes()).unwrap();
}
