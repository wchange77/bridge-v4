use super::*;
use crate::{git_gate::{Args, parse}, vessel::property_rng::Random};

#[test]
fn git_gate_seeded_10000() {
    const SEED: u64 = 0x6769745f_67617465;
    let mut rng = Random(SEED);
    let root = "/fixture/repos";
    let default = "refs/heads/发布\u{3000}";
    let levels = [Level::Read, Level::Handback, Level::Merge, Level::Owner];
    let operations = ["git-upload-pack", "git upload-pack", "git-receive-pack", "git receive-pack"];
    let mut samples = [0; 4];
    for sample in 0..10_000 {
        let name = format!("demo-{sample:04x}");
        let op = rng.below(operations.len());
        let command = operations[op];
        let path_case = rng.below(15);
        let path = match path_case {
            0 => format!("{root}/{name}.git"),
            1 => format!("~/{name}.git"),
            2 => format!("/{name}.git/"),
            3 => name.clone(),
            4 => format!("{root}/../{name}.git"),
            5 => format!("{root}-other/{name}.git"),
            6 => format!("..\\{name}.git"),
            7 => format!("{root}/%2e%2e/{name}.git"),
            8 => format!("{root}/\u{ff0e}\u{ff0e}/{name}.git"),
            9 => format!("é-{name}.git"),
            10 => format!("e\u{301}-{name}.git"),
            11 => format!("{name}.git.git"),
            12 => format!("{root}/{name}.git\n"),
            13 => format!("{name}.git\0"),
            _ => format!("{name}.git' --flags"),
        };
        let actual = parse(&format!("{command} '{path}'"), root);
        let expected_op = if op < 2 { "git-upload-pack" } else { "git-receive-pack" };
        if path_case < 4 {
            assert_eq!(actual, Ok((expected_op, name.clone())), "seed={SEED:x} sample={sample}");
        } else { assert!(actual.is_err(), "seed={SEED:x} sample={sample} {path:?}"); }

        let level_index = rng.below(levels.len());
        samples[level_index] += 1;
        let level = levels[level_index];
        let category = rng.below(14);
        let reference = match category {
            0 => "refs/heads/main".to_string(),
            1 => default.to_string(),
            2 => format!("refs/heads/handback/alice/{name}"),
            3 => format!("refs/heads/handback/alice-other/{name}"),
            4 => format!("refs/heads/发布/{name}"),
            5 => format!("refs/tags/{name}"),
            6 => format!("refs/vessel/merged/{name}"),
            7 => "refs/heads/handback".to_string(),
            8 => "refs/heads/team/../demo".to_string(),
            9 => "refs/heads/team//demo".to_string(),
            10 => "refs/heads/cache.lock/keep".to_string(),
            11 => "refs/heads/branch@{1".to_string(),
            12 => "refs/heads/branch\t".to_string(),
            _ => "outside/demo".to_string(),
        };
        let action = rng.below(5);
        let direct = rng.below(4) > 0;
        let ff = rng.below(2) == 0;
        let width = if rng.below(2) == 0 { 40 } else { 64 };
        let old = if matches!(action, 0 | 4) { "0" } else { "1" }.repeat(width);
        let new = match action { 2 | 4 => "0".repeat(width), 3 => "2".repeat(width - 1), _ => "2".repeat(width) };
        let ordinary_write = action == 0 || action == 1 && ff;
        let owner_write = action < 3;
        let expected = direct && match category {
            0 | 1 => level_index == 3 && action == 0,
            2 => level_index == 3 && owner_write || level_index > 0 && ordinary_write,
            3 | 5 => level_index == 3 && owner_write,
            4 => level_index == 3 && owner_write || level_index == 2 && ordinary_write,
            7 => level_index == 3 && action == 2,
            _ => false,
        };
        let line = format!("{old} {new} {reference}");
        assert_eq!(permitted(level, "alice", &line, default, |_| direct, |_, _| ff), expected,
            "seed={SEED:x} sample={sample} {level:?} ref={reference:?} operation={action}");

        let args = ["--state".to_string(), root.to_string(), "--member".to_string()];
        assert!(Args::get(&args).is_err());
    }
    eprintln!("git_gate seed={SEED:x} samples=10000 ro/handback/merge/owner={samples:?}");
}
