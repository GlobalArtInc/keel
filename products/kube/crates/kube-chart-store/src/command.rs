use crate::address::REGISTRY;

const RELEASE_MAX: usize = 53;
const NAMELESS: &str = "chart";

pub(crate) fn install(chart: &str, url: &str, version: &str) -> String {
    let release = release_of(chart);
    let from = if url.starts_with(REGISTRY) {
        quoted(url)
    } else {
        format!("{} \\\n  --repo {}", quoted(chart), quoted(url))
    };
    [
        format!("helm upgrade --install {release} {from}"),
        format!("--version {}", quoted(version)),
        format!("--namespace {release} --create-namespace"),
    ]
    .join(" \\\n  ")
}

fn release_of(chart: &str) -> String {
    let name: String = chart
        .chars()
        .map(|sign| sign.to_ascii_lowercase())
        .map(|sign| match sign {
            'a'..='z' | '0'..='9' => sign,
            _ => '-',
        })
        .skip_while(|sign| *sign == '-')
        .take(RELEASE_MAX)
        .collect();
    match name.trim_end_matches('-') {
        "" => NAMELESS.to_owned(),
        name => name.to_owned(),
    }
}

fn quoted(text: &str) -> String {
    let is_plain = |sign: u8| sign.is_ascii_alphanumeric() || b"-._/:+@%,=".contains(&sign);
    if !text.is_empty() && text.bytes().all(is_plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_names_the_chart_its_repository_and_its_version() {
        assert_eq!(
            install(
                "storefront",
                "https://charts.example.com/shop",
                "4.2.1+build.7"
            ),
            [
                "helm upgrade --install storefront storefront \\",
                "  --repo https://charts.example.com/shop \\",
                "  --version 4.2.1+build.7 \\",
                "  --namespace storefront --create-namespace",
            ]
            .join("\n")
        );
        assert_eq!(
            install(
                "storefront",
                "oci://registry.example.com/charts/shop",
                "4.2.1+build.7"
            ),
            [
                "helm upgrade --install storefront oci://registry.example.com/charts/shop \\",
                "  --version 4.2.1+build.7 \\",
                "  --namespace storefront --create-namespace",
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_foreign_text_stays_one_word_of_the_command() {
        for (text, expected) in [
            (
                "https://charts.example.com/a;id",
                "'https://charts.example.com/a;id'",
            ),
            (
                "https://charts.example.com/$(id)",
                "'https://charts.example.com/$(id)'",
            ),
            (
                "https://charts.example.com/it's",
                r"'https://charts.example.com/it'\''s'",
            ),
            (
                "https://[2001:db8::1]/charts",
                "'https://[2001:db8::1]/charts'",
            ),
            ("", "''"),
        ] {
            assert_eq!(quoted(text), expected);
        }
    }

    #[test]
    fn a_release_takes_the_name_of_the_chart_as_far_as_kubernetes_admits_it() {
        let long = "a".repeat(80);
        let cut = format!("{}-tail", "a".repeat(RELEASE_MAX - 1));
        for (chart, release) in [
            ("My_Chart.v2", "my-chart-v2"),
            ("-chart-", "chart"),
            ("...", NAMELESS),
            (long.as_str(), &long[..RELEASE_MAX]),
            (cut.as_str(), &cut[..RELEASE_MAX - 1]),
        ] {
            assert_eq!(release_of(chart), release, "{chart}");
        }
    }
}
