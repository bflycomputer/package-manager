use libpm::Catalog;

#[test]
fn install_rejects_an_unknown_app_id() {
    let catalog = Catalog::load().expect("catalog should load");
    let error = catalog
        .install(u64::MAX)
        .expect_err("an unknown app ID must not reach a package manager");

    assert_eq!(
        error.to_string(),
        format!("app {} is not in the package catalog", u64::MAX)
    );
}

#[test]
fn pm_root_rejects_commands_other_than_pacman_and_nix() {
    let status = std::process::Command::new("sh")
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/../pm-root"), "id"])
        .env("PKEXEC_UID", "0")
        .status()
        .expect("sh should start");

    assert_eq!(status.code(), Some(2));
}

#[test]
fn pm_root_only_allows_pond_boot_bless_arm_auto() {
    for args in [
        vec!["pond-boot-bless", "init"],
        vec!["pond-boot-bless", "arm", "--env", "/tmp/evil"],
        vec!["pond-boot-bless", "arm-auto", "--env", "/tmp/evil"],
    ] {
        let status = std::process::Command::new("sh")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../pm-root"))
            .args(&args)
            .env("PKEXEC_UID", "0")
            .status()
            .expect("sh should start");

        assert_eq!(status.code(), Some(2), "args: {:?}", args);
    }
}

#[test]
fn pm_root_runs_pond_boot_bless_arm_auto_with_fixed_arguments() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("temp dir");
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create fake bin dir");
    let args_file = dir.path().join("args");
    let fake = bin_dir.join("pond-boot-bless");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\n", args_file.display()),
    )
    .expect("write fake pond-boot-bless");
    let mut permissions = std::fs::metadata(&fake)
        .expect("fake metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&fake, permissions).expect("chmod fake pond-boot-bless");

    let original = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pm-root"
    ))
    .expect("read pm-root");
    let ticket_dir = dir.path().join("run");
    let script = original
        .replace("/usr/bin/", &format!("{}/", bin_dir.display()))
        .replace("/run/pond-pm", &ticket_dir.display().to_string());
    let pm_root = dir.path().join("pm-root");
    std::fs::write(&pm_root, script).expect("write temporary pm-root");

    let status = std::process::Command::new("sh")
        .arg(&pm_root)
        .args(["pond-boot-bless", "arm-auto"])
        .env("PKEXEC_UID", "1234")
        .status()
        .expect("sh should start");

    assert!(status.success(), "status: {status:?}");
    assert_eq!(
        std::fs::read_to_string(&args_file).expect("read recorded args"),
        "arm-auto\n"
    );
    assert!(ticket_dir.join("1234").is_file());
}
