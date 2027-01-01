    // Also compiled from the injected source by agent-scripts, without GPUI.
    fn settled() -> Mutex<Jobs> {
        let jobs = Mutex::<Jobs>::default();
        let generation = jobs.lock().unwrap().schedule();
        drop(enter(&jobs, Scan::Index, Instant::now));
        drop(enter(&jobs, Scan::Git, Instant::now));
        {
            let mut j = jobs.lock().unwrap();
            j.deliver(generation, true);
            j.release();
            assert!(j.ready(Some(generation), false).unwrap());
        }
        jobs
    }

    #[test]
    fn isolated_git_ready_offline() {
        let jobs = Mutex::<Jobs>::default();
        let ready = |project| jobs.lock().unwrap().ready(project, false).unwrap();
        assert!(!ready(Some(0)));
        let old = jobs.lock().unwrap().schedule();
        assert!(!ready(Some(old)));
        let cancelled = enter(&jobs, Scan::Git, Instant::now);
        let current = jobs.lock().unwrap().schedule();
        drop(enter(&jobs, Scan::Git, Instant::now));
        assert!(!ready(Some(current)));
        jobs.lock().unwrap().deliver(current, true);
        jobs.lock().unwrap().release();
        assert!(!ready(Some(current)));
        drop(cancelled);
        assert!(!ready(Some(current))); // Old closure still retained.
        jobs.lock().unwrap().release();
        assert!(!ready(None));
        assert!(!ready(Some(old)));
        let index = enter(&jobs, Scan::Index, Instant::now);
        assert!(!ready(Some(current)));
        drop(index);
        assert!(ready(Some(current)));
        let mut j = jobs.lock().unwrap();
        assert!(j.ready(Some(current), true).is_err());
        let next = j.schedule();
        j.release();
        assert!(!j.ready(Some(next), false).unwrap());
        assert!(j.ready(Some(next), true).is_err());
        j.deliver(next, false);
        assert!(j.ready(Some(next), false).is_err());
    }

    #[test]
    fn isolated_git_race() {
        let origin = Instant::now();
        let clock = || Reading { at: origin, thread: Duration::ZERO, process: Duration::ZERO };
        let jobs = settled();
        assert!(jobs.lock().unwrap().returned(Some(1)).is_err());
        bracket(&jobs, clock, || ());
        assert!(jobs.lock().unwrap().returned(None).is_err());
        let line = jobs.lock().unwrap().returned(Some(1)).unwrap();
        assert_eq!(line, "isolated_git_ready ready=1,1,1,1,1,1,0,0 start=1,1,1,1,1,1,0,0 end=1,1,1,1,1,1,0,0 returned=1,1,1,1,1,1,0,0");

        // No worker ever runs. Even a cancelled queued scan poisons the sample.
        for when in 0..3 {
            let jobs = settled();
            let queue = |phase| {
                if phase == when {
                    let mut j = jobs.lock().unwrap();
                    j.schedule();
                    j.release();
                }
            };
            queue(0);
            let (_, record) = bracket(&jobs, clock, || queue(1));
            queue(2);
            assert!(record.overlap.iter().all(|o| o.jobs == 0 && o.busy.is_zero()));
            assert!(jobs.lock().unwrap().returned(Some(1)).is_err());
        }

        for kind in 0..2 {
            for nanos in [0, 1, 2000] {
                let jobs = settled();
                let tick = std::cell::Cell::new(origin);
                let (_, record) = bracket(&jobs, || Reading { at: tick.get(), ..clock() }, || {
                    let scan = if kind == 0 { Scan::Index } else { Scan::Git };
                    let _running = enter(&jobs, scan, || tick.get());
                    tick.set(origin + Duration::from_nanos(nanos));
                });
                assert_eq!(record.overlap[kind].jobs, 1);
                assert_eq!(record.overlap[kind].busy, Duration::from_nanos(nanos));
                assert_eq!(record.overlap[1-kind].jobs, 0);
                assert!(jobs.lock().unwrap().returned(Some(1)).is_err());
            }
        }
        for before in [true, false] {
            let jobs = settled();
            let short = || drop(enter(&jobs, Scan::Index, || origin));
            if before { short(); }
            bracket(&jobs, clock, || ());
            if !before { short(); }
            assert!(jobs.lock().unwrap().returned(Some(1)).is_err());
        }
    }
