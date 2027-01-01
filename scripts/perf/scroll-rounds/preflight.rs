#[cfg(test)]
mod round_preflight {
    use super::*;
    // CLOCK

    // Python supplies controlled children and checks their independent ledger
    // against the work directory, both reports and the T165 decoder.
    #[test]
    fn run_pair() {
        let path = std::env::var_os("ROUND_PREFLIGHT").unwrap();
        let data = std::fs::read(path).unwrap();
        let args: Vec<String> = serde_json::from_slice(&data).unwrap();
        let mut clock = Clock::default();
        let result = paired_run(&args, &mut clock);
        if std::env::var_os("ROUND_REJECT").is_some() {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap());
            assert_eq!(clock.0, [2, 30, 2, 30]);
        }
    }
}
