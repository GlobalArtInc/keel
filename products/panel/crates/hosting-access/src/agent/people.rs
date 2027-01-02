use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use keel::prelude::*;

use super::folder::failed;
use crate::rules;

const USERS: &str = "etc/passwd";
const GROUPS: &str = "etc/group";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Person {
    pub(super) name: String,
    pub(super) uid: u32,
    pub(super) group: u32,
    pub(super) home: PathBuf,
}

struct Group {
    name: String,
    number: u32,
    members: Vec<String>,
}

pub(super) struct People {
    people: BTreeMap<String, Person>,
    groups: Vec<Group>,
}

impl People {
    pub(super) fn read(base: &Path) -> Result<Self, AgentOpError> {
        let text = |file: &str| {
            let path = base.join(file);
            fs::read_to_string(&path).map_err(|error| failed(&path, &error))
        };
        let mut people = BTreeMap::new();
        for person in text(USERS)?.lines().filter_map(person_of) {
            people.entry(person.name.clone()).or_insert(person);
        }
        Ok(Self {
            people,
            groups: text(GROUPS)?.lines().filter_map(group_of).collect(),
        })
    }

    pub(super) fn all(&self) -> impl Iterator<Item = &Person> {
        self.people.values()
    }

    pub(super) fn person(&self, name: &str) -> Option<&Person> {
        self.people.get(name)
    }

    pub(super) fn is_of_another(&self, uid: u32, name: &str) -> bool {
        self.all()
            .any(|person| person.uid == uid && person.name != name)
    }

    pub(super) fn is_member(&self, group: &str, name: &str) -> Option<bool> {
        let group = self.groups.iter().find(|found| found.name == group)?;
        Some(group.members.iter().any(|member| member == name))
    }

    pub(super) fn members(&self, group: &str) -> impl Iterator<Item = &String> {
        let found = self.groups.iter().filter(move |found| found.name == group);
        found.flat_map(|group| &group.members)
    }

    pub(super) fn groups_of(&self, person: &Person) -> Vec<&str> {
        let groups = self.groups.iter().filter(|group| group.holds(person));
        groups.map(|group| group.name.as_str()).collect()
    }

    pub(super) fn administers(&self, person: &Person) -> Option<&str> {
        let mut groups = self.groups.iter();
        let group = groups.find(|group| {
            rules::is_group_of_administrators(&group.name, group.number) && group.holds(person)
        })?;
        Some(&group.name)
    }
}

impl Group {
    fn holds(&self, person: &Person) -> bool {
        self.number == person.group || self.members.contains(&person.name)
    }
}

fn person_of(line: &str) -> Option<Person> {
    let fields: Vec<&str> = line.split(':').collect();
    let [name, _, uid, group, _, home, _] = fields[..] else {
        return None;
    };
    Some(Person {
        name: name.to_owned(),
        uid: uid.parse().ok()?,
        group: group.parse().ok()?,
        home: PathBuf::from(home),
    })
}

fn group_of(line: &str) -> Option<Group> {
    let fields: Vec<&str> = line.split(':').collect();
    let [name, _, number, members] = fields[..] else {
        return None;
    };
    let members = members.split(',').filter(|member| !member.is_empty());
    Some(Group {
        name: name.to_owned(),
        number: number.parse().ok()?,
        members: members.map(str::to_owned).collect(),
    })
}
