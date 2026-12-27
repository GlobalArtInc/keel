use std::str::FromStr;

const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 26;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the number of an installation or a node is a ULID in capitals")]
    Number,
    #[error("the name belongs neither to a panel nor to a node")]
    Name,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Name {
    Panel { instance: String },
    Node { node: String, instance: String },
}

pub fn panel_name(instance: &str) -> Result<String, NameError> {
    Ok(format!("panel.{}.keel.internal", label(instance)?))
}

pub fn node_name(node: &str, instance: &str) -> Result<String, NameError> {
    Ok(format!(
        "{}.node.{}.keel.internal",
        label(node)?,
        label(instance)?
    ))
}

impl FromStr for Name {
    type Err = NameError;

    fn from_str(text: &str) -> Result<Self, NameError> {
        let labels: Vec<&str> = text.split('.').collect();
        match labels[..] {
            ["panel", instance, "keel", "internal"] => Ok(Self::Panel {
                instance: number(instance)?,
            }),
            [node, "node", instance, "keel", "internal"] => Ok(Self::Node {
                node: number(node)?,
                instance: number(instance)?,
            }),
            _ => Err(NameError::Name),
        }
    }
}

fn label(number: &str) -> Result<String, NameError> {
    if is_number(number) {
        Ok(number.to_ascii_lowercase())
    } else {
        Err(NameError::Number)
    }
}

fn number(label: &str) -> Result<String, NameError> {
    let number = label.to_ascii_uppercase();
    if is_number(&number) && number.to_ascii_lowercase() == label {
        Ok(number)
    } else {
        Err(NameError::Name)
    }
}

pub(crate) fn is_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == LENGTH
        && (b'0'..=b'7').contains(&bytes[0])
        && bytes.iter().all(|byte| ALPHABET.contains(byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
    const NODE: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVW";

    #[test]
    fn a_name_is_lowercase_and_reads_back_to_the_numbers_it_was_made_of() {
        let panel = panel_name(INSTANCE).unwrap();
        let node = node_name(NODE, INSTANCE).unwrap();
        assert_eq!(panel, "panel.01jfyq4t5zk8m2n3p4q5r6s7t8.keel.internal");
        assert_eq!(
            node,
            "01jfyq9abcdefghjkmnpqrstvw.node.01jfyq4t5zk8m2n3p4q5r6s7t8.keel.internal"
        );
        assert_eq!(
            panel.parse(),
            Ok(Name::Panel {
                instance: INSTANCE.to_owned()
            })
        );
        assert_eq!(
            node.parse(),
            Ok(Name::Node {
                node: NODE.to_owned(),
                instance: INSTANCE.to_owned()
            })
        );
    }

    #[test]
    fn a_number_or_a_name_of_another_form_is_refused() {
        for number in [
            "",
            "01jfyq4t5zk8m2n3p4q5r6s7t8",
            "81JFYQ4T5ZK8M2N3P4Q5R6S7T8",
            "01JFYQ4T5ZK8M2N3P4Q5R6S7T",
            "01JFYQ4T5ZK8M2N3P4Q5R6S7TU",
            "01JFYQ4T5ZK8M2N3P4Q5R6S7.8",
        ] {
            assert_eq!(panel_name(number), Err(NameError::Number), "{number}");
            assert_eq!(node_name(number, INSTANCE), Err(NameError::Number));
            assert_eq!(node_name(NODE, number), Err(NameError::Number));
        }
        let panel = panel_name(INSTANCE).unwrap();
        for name in [
            String::new(),
            panel.to_ascii_uppercase(),
            format!("{panel}."),
            format!("x.{panel}"),
            panel.replace("panel.", "*."),
            panel.replace("panel.", "panel.node."),
            panel.replace("internal", "example"),
            node_name(NODE, INSTANCE)
                .unwrap()
                .replace(".node.", ".panel."),
        ] {
            assert_eq!(name.parse::<Name>(), Err(NameError::Name), "{name}");
        }
    }
}
