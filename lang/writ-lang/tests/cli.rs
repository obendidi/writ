use std::fs;
use std::process::Command;

#[test]
fn check_and_run_slugify() {
    let dir = std::env::temp_dir().join(format!("writ-lang-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let wr = dir.join("slug.wr");
    let contract = dir.join("slug.writ");
    let args = dir.join("args.json");
    fs::write(
        &wr,
        "implements slug\n\nfn slugify(title):\n    return title.lower()\n",
    )
    .unwrap();
    fs::write(
        &contract,
        "writ slug\n\nfn slugify(title: str) -> str:\n    examples:\n        slugify(\"Hi\") == \"hi\"\n",
    )
    .unwrap();
    fs::write(&args, "[\"Hi\"]\n").unwrap();
    let bin = env!("CARGO_BIN_EXE_writ-lang");
    let check = Command::new(bin)
        .args(["check", wr.to_str().unwrap(), contract.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check.stdout), "ok\n");
    let run = Command::new(bin)
        .args([
            "run",
            wr.to_str().unwrap(),
            contract.to_str().unwrap(),
            "slugify",
            args.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("result: \"hi\""), "{stdout}");
    assert!(stdout.contains("port_calls:"), "{stdout}");
    let _ = fs::remove_dir_all(&dir);
}
