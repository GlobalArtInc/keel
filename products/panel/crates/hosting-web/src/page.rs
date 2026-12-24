use keel::prelude::*;
use keel_hosting_users::api::StarterPage;
use minijinja::{Environment, UndefinedBehavior};

const FILE: &str = "index.html";
const TEMPLATE: &str = "panel/site-index.html.j2";
const SOURCE: &str = include_str!("../templates/panel/site-index.html.j2");
const PAGE: &str = "hosting.site.error.page";

pub(crate) fn starter(domain: &str, root: &str) -> Result<StarterPage> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    let text = env
        .render_named_str(TEMPLATE, SOURCE, json!({ "domain": domain, "root": root }))
        .map_err(|error| KeelError::internal(PAGE).source(error))?;
    Ok(StarterPage {
        name: FILE,
        content: text.into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::ROOT_MAX;

    const DOMAIN_MAX: usize = 253;
    const PAGE_MAX: usize = 1536;

    fn text(domain: &str, root: &str) -> String {
        let page = starter(domain, root).expect("the page renders");
        assert_eq!(page.name, "index.html");
        String::from_utf8(page.content).expect("a text")
    }

    #[test]
    fn the_page_names_the_domain_and_the_directory_and_escapes_both() {
        let page = text("example.com", "public");
        assert!(page.contains("<h1>example.com</h1>"), "{page}");
        assert!(
            page.contains("This site is ready. Upload its files to public to replace this page."),
            "{page}"
        );
        assert!(page.contains("prefers-color-scheme: dark"), "{page}");
        for absent in ["<script", "http", "url(", "eel"] {
            assert!(!page.contains(absent), "{absent} in {page}");
        }
        let hostile = text("<b>x</b>", "\"><script>");
        assert!(
            !hostile.contains("<b>") && !hostile.contains("<script"),
            "{hostile}"
        );
    }

    #[test]
    fn the_page_stays_small_with_the_longest_domain_and_root() {
        let root = "a/".repeat(ROOT_MAX / 2 - 1) + "ab";
        assert_eq!(root.len(), ROOT_MAX);
        let page = text(&"a".repeat(DOMAIN_MAX), &root);
        assert!(page.len() < PAGE_MAX, "{} bytes", page.len());
    }
}
