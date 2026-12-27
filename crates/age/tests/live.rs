use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use keel_age::{CHUNK_SIZE, Identity, Opener, Sealer, open_with_passphrase, seal_with_passphrase};
use tempfile::TempDir;

const LENGTHS: [usize; 4] = [0, 11, CHUNK_SIZE, 2 * CHUNK_SIZE + 11];
const PASSPHRASE: &str = "a passphrase for the test";

struct Stand {
    dir: TempDir,
    identity: Identity,
}

impl Stand {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let identity = Identity::generate().unwrap();
        fs::write(dir.path().join("key.txt"), key_file(&identity)).unwrap();
        Self { dir, identity }
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.dir.path().join(name), bytes).unwrap();
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.dir.path().join(name)).unwrap()
    }

    fn age(&self, arguments: &[&str]) -> Vec<u8> {
        run(Command::new("age").args(arguments), self.dir.path(), "")
    }

    fn age_on_a_terminal(&self, arguments: &str, typed: &str) {
        let mut command = Command::new("script");
        command.args(["-qec", &format!("age {arguments}"), "/dev/null"]);
        run(&mut command, self.dir.path(), typed);
    }

    fn seal(&self, text: &[u8]) -> Vec<u8> {
        let (mut sealed, mut sealer) = Sealer::to(&self.identity.recipient()).unwrap();
        sealer.update(text, &mut sealed).unwrap();
        sealer.finish(&mut sealed).unwrap();
        sealed
    }
}

fn run(command: &mut Command, dir: &Path, typed: &str) -> Vec<u8> {
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(typed.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    output.stdout
}

fn key_file(identity: &Identity) -> String {
    format!("{}\n", *identity.to_text())
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|at| (at % 251) as u8).collect()
}

#[test]
#[ignore = "needs the utility age"]
fn the_utility_opens_our_copies() {
    let stand = Stand::new();
    for len in LENGTHS {
        stand.write("copy.age", &stand.seal(&sample(len)));
        let text = stand.age(&["-d", "-i", "key.txt", "copy.age"]);
        assert!(text == sample(len), "{len} bytes");
    }
}

#[test]
#[ignore = "needs the utility age"]
fn we_open_the_copies_of_the_utility() {
    let stand = Stand::new();
    let recipient = stand.identity.recipient().to_string();
    for len in LENGTHS {
        stand.write("copy", &sample(len));
        stand.age(&["-r", &recipient, "-o", "copy.age", "copy"]);
        let mut opener = Opener::with(&stand.identity);
        let mut text = Vec::new();
        opener.update(&stand.read("copy.age"), &mut text).unwrap();
        opener.finish(&mut text).unwrap();
        assert!(text == sample(len), "{len} bytes");
    }
}

#[test]
#[ignore = "needs the utility age and script of util-linux"]
fn the_utility_opens_a_copy_with_our_key_file_under_a_passphrase() {
    let stand = Stand::new();
    let key = key_file(&stand.identity);
    stand.write(
        "key.age",
        &seal_with_passphrase(key.as_bytes(), PASSPHRASE).unwrap(),
    );
    stand.write("copy.age", &stand.seal(&sample(100)));
    stand.age_on_a_terminal("-d -i key.age -o copy copy.age", &format!("{PASSPHRASE}\n"));
    assert_eq!(stand.read("copy"), sample(100));
}

#[test]
#[ignore = "needs the utility age and script of util-linux"]
fn we_open_a_key_file_the_utility_put_under_a_passphrase() {
    let stand = Stand::new();
    stand.age_on_a_terminal(
        "-p -o key.age key.txt",
        &format!("{PASSPHRASE}\n{PASSPHRASE}\n"),
    );
    let key = open_with_passphrase(&stand.read("key.age"), PASSPHRASE).unwrap();
    assert_eq!(*key, key_file(&stand.identity).as_bytes());
}
