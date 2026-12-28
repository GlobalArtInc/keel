use std::env;
use std::path::PathBuf;
use std::process::Command;

const ADVICE: &str = "the dictionaries are not here: run python3 hack/words.py";

fn main() {
    let Some(manifest) = env::var_os("CARGO_MANIFEST_DIR") else {
        println!("cargo::error=CARGO_MANIFEST_DIR is not set");
        return;
    };
    let root = PathBuf::from(manifest).join("../..");
    let script = root.join("hack/words.py");
    let projects = root.join("contracts/i18n.json");
    println!("cargo::rerun-if-changed={}", script.display());
    println!("cargo::rerun-if-changed={}", projects.display());
    let output = match Command::new("python3")
        .arg(&script)
        .arg("--missing-only")
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            println!("cargo::error={ADVICE} (python3 could not be started: {error})");
            return;
        }
    };
    let said = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        for line in said.lines() {
            println!("cargo::warning={line}");
        }
        for dictionary in String::from_utf8_lossy(&output.stdout).lines() {
            println!(
                "cargo::rerun-if-changed={}",
                root.join(dictionary).display()
            );
        }
    } else {
        for line in said.lines() {
            println!("cargo::error={line}");
        }
        println!("cargo::error={ADVICE} ({})", output.status);
    }
}
