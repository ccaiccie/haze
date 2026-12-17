use std::fs;
use std::path::Path;
use std::process::Command;

fn script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/package-release.sh")
}

fn package(reference: &str, expected_name: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("target/x/release")).unwrap();
    fs::create_dir_all(root.join("packaging/linux")).unwrap();
    fs::write(root.join("target/x/release/haze"), "bin").unwrap();
    fs::write(root.join("LICENSE"), "l").unwrap();
    fs::write(root.join("README.md"), "r").unwrap();
    fs::write(root.join("packaging/linux/haze.service"), "s").unwrap();

    let out = Command::new("bash")
        .arg(script())
        .args([reference, "x86_64", "x"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let tarball = root.join(format!("{expected_name}.tar.gz"));
    assert!(tarball.exists());
    assert!(root.join(format!("{expected_name}.tar.gz.sha256")).exists());
    let listing = Command::new("tar").arg("tzf").arg(&tarball).output().unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout).to_string();
    for file in ["haze", "LICENSE", "README.md", "haze.service"] {
        assert!(
            listing.lines().any(|l| l == format!("{expected_name}/{file}")),
            "{file} missing from {listing}"
        );
    }
}

#[test]
fn a_pull_request_ref_with_a_slash_packages() {
    package("123/merge", "haze-123-merge-linux-x86_64");
}

#[test]
fn a_tag_ref_packages() {
    package("v0.2.0", "haze-v0.2.0-linux-x86_64");
}
