    #[gpui_kit::test]
    async fn isolated_git_ready(cx: &mut TestAppContext) {
        let t = Arc::new(Timeline {
            jobs: Mutex::default(),
            time: Mutex::new(Instant::now()),
        });
        let executor = &cx.background_executor;
        let ready = |generation| t.jobs.lock().unwrap().ready(generation, false).unwrap();
        let index = t.clone();
        let startup = index_worker(executor, t.observer(), move || {
            assert_eq!(index.jobs.lock().unwrap().running, [1, 0]);
        });
        cx.run_until_parked();
        startup.await;
        let lease = t.observer().scheduled().unwrap();
        let project = Some(lease.generation);
        assert!(!ready(project));
        let queued = lease.clone();
        let git = t.clone();
        let work = git_worker(executor, t.observer(), move || {
            let _queued = queued;
            let mut j = git.jobs.lock().unwrap();
            assert_eq!(j.running, [0, 1]);
            assert!(!j.ready(project, false).unwrap());
            Err::<(), _>(storm_git::Error::NotRepository)
        });
        let mut work = std::pin::pin!(work);
        let mut poll = || work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert!(poll().is_pending());
        assert!(!ready(project)); // Debounce.
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        assert!(poll().is_pending());
        assert_eq!(t.jobs.lock().unwrap().running, [0, 0]);
        assert!(!ready(project)); // Queued.
        cx.run_until_parked();
        assert_eq!(t.jobs.lock().unwrap().running, [0, 0]);
        assert!(!ready(project)); // Worker exited, foreground not polled.
        let result = work.await;
        lease.delivered(&result);
        drop(lease);
        let index = t.clone();
        let pending = index_worker(executor, t.observer(), move || {
            assert!(!index.jobs.lock().unwrap().ready(project, false).unwrap());
        });
        assert!(!ready(None)); // Index queued.
        cx.run_until_parked();
        assert!(!ready(None)); // Foreground has not installed the index.
        pending.await;
        assert!(ready(project));

        // Replace a scan while its cancelled closure is still running.
        let old = t.observer().scheduled().unwrap();
        let cancelled = old.clone();
        let git = t.clone();
        let work = git_worker(executor, t.observer(), move || {
            drop(old);
            let next = git.observer().scheduled().unwrap();
            let generation = next.generation;
            drop(Scan::Git.start(&git.observer()));
            next.delivered(&Ok(()));
            drop(next);
            assert!(!git.jobs.lock().unwrap().ready(Some(generation), false).unwrap());
            drop(cancelled);
            assert!(!git.jobs.lock().unwrap().ready(Some(generation), false).unwrap());
            generation
        });
        let mut work = std::pin::pin!(work);
        assert!(work.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        cx.run_until_parked();
        executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        let generation = work.await;
        assert!(!ready(project));
        assert!(ready(Some(generation)));
        let failed = t.observer().scheduled().unwrap();
        let generation = failed.generation;
        failed.delivered(&Err::<(), _>(storm_git::Error::BareRepository));
        drop(failed);
        assert!(t.jobs.lock().unwrap().ready(Some(generation), false).is_err());
        assert!(t.jobs.lock().unwrap().ready(Some(generation), true).is_err());
    }

    #[gpui_kit::test]
    async fn isolated_git_ready_dispatch(cx: &mut TestAppContext) {
        use super::super::{find_dispatch, find_returned};
        use storm_workspace::{ChangeKind, FileChange};

        let timeline = Arc::new(Timeline {
            jobs: Mutex::default(),
            time: Mutex::new(Instant::now()),
        });
        MOUNTED.with(|t| *t.borrow_mut() = Some(timeline.clone()));
        let root = crate::tests::temp_project("isolated-find-dispatch");
        let removed = root.join("old.ts");
        std::fs::write(&removed, "old").unwrap();
        std::fs::write(root.join("keep.ts"), "keep").unwrap();
        cx.update(crate::init);
        let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
        cx.run_until_parked();
        let window = open.await.unwrap();
        let launches = Cell::new(0);
        let poll = |cx: &mut TestAppContext, deadline| {
            find_dispatch(&window, cx, deadline, |(dir, files)| {
                launches.set(launches.get() + 1);
                assert_eq!(dir, root);
                files
            })
        };
        let later = Instant::now() + Duration::from_secs(30);
        window.update(cx, |view, _, _| {
            assert_eq!(view.isolated_find_inputs().unwrap().1.len(), 2);
            assert!(view.git.observed_git.is_some());
        }).unwrap();
        assert!(poll(cx, later).unwrap().is_none()); // Git still debouncing.
        cx.background_executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        let generation = window.update(cx, |view, _, _| {
            let (dir, generation) = view.git.observed_git.as_mut().unwrap();
            assert_eq!(*dir, root);
            assert_eq!(timeline.jobs.lock().unwrap().snapshot().completed, *generation);
            *dir = root.join("other");
            *generation
        }).unwrap();
        assert!(poll(cx, later).unwrap().is_none());
        window.update(cx, |view, _, cx| {
            view.git.observed_git = Some((root.clone(), generation));
            view.project_activation_changed(false, cx);
            // Deliver the watcher event directly so no second watcher races it.
            view.apply_changes(&[FileChange { path: removed, kind: ChangeKind::Removed }], cx);
            assert!(view.git.observed_git.as_ref().unwrap().1 > generation);
        }).unwrap();
        cx.run_until_parked();
        cx.background_executor.advance_clock(SCAN_DELAY);
        cx.run_until_parked();
        window.update(cx, |view, _, _| {
            let (dir, current) = view.git.observed_git.as_ref().unwrap();
            assert_eq!(dir, &root);
            let counts = timeline.jobs.lock().unwrap().snapshot();
            assert_eq!(counts.completed, *current);
            assert_eq!(counts.released, *current);
            assert_eq!(counts.active, [0, 0]);
            assert_eq!(view.perf_search_inputs().unwrap().1.len(), 2);
            assert!(view.isolated_find_inputs().is_none());
        }).unwrap();
        assert!(poll(cx, later).unwrap().is_none());
        window.update(cx, |view, _, cx| {
            view.project_activation_changed(true, cx);
            assert!(view.perf_search_inputs().is_none());
        }).unwrap();
        assert!(poll(cx, later).unwrap().is_none());
        cx.run_until_parked();
        assert!(poll(cx, Instant::now()).is_err());
        assert_eq!(launches.get(), 0);
        let files = poll(cx, later).unwrap().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].as_str(), "keep.ts");
        assert_eq!(launches.get(), 1);

        timeline.sample(|| ());
        window.update(cx, |view, _, cx| {
            find_returned(view).unwrap();
            view.project_activation_changed(false, cx);
            // Isolate index invalidation from the independent Git race guard.
            view.update_index_for_changes(&[FileChange {
                path: root.join("keep.ts"), kind: ChangeKind::Removed,
            }], cx);
            assert!(find_returned(view).is_err());
            view.evict_project_search(cx); // Clears pending but requires a rebuild.
            assert!(view.perf_search_inputs().is_some());
            assert!(find_returned(view).is_err());
        }).unwrap();
        assert!(poll(cx, later).unwrap().is_none());
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(poll(cx, later).err().unwrap().to_string(), "lost Find window");
        assert_eq!(launches.get(), 1);
        MOUNTED.with(|t| *t.borrow_mut() = None);
        std::fs::remove_dir_all(root).unwrap();
    }
