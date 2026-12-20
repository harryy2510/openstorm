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
