fn main() {
    println!("cargo::rerun-if-changed=i18n/en.json");
    println!("cargo::rerun-if-changed=i18n/ru.json");
    if !std::path::Path::new("i18n/en.json").exists() {
        println!("cargo::error=the words are not here yet: run python3 hack/words.py");
    }
}
