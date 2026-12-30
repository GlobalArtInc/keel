use std::fmt::Debug;
use std::time::Duration;

use super::daemon::{connect, encoded, guest, words};
use crate::{
    Connection, DestroyFlags, DiskError, DiskErrorCode, DomainStatus, Options, RebootFlags, Result,
    ShutdownFlags, StartFlags, UndefineFlags, Version, XmlFlags,
};

const REMOTE: u32 = 0x2000_8086;
const QEMU: u32 = 0x2000_8087;

struct Row {
    program: u32,
    number: i32,
    request: Vec<u8>,
    answer: Vec<u8>,
    call: fn(&Connection) -> Result<String>,
    outcome: String,
}

fn row(
    number: i32,
    request: Vec<u8>,
    answer: Vec<u8>,
    call: fn(&Connection) -> Result<String>,
    outcome: &dyn Debug,
) -> Row {
    Row {
        program: REMOTE,
        number,
        request,
        answer,
        call,
        outcome: format!("{outcome:?}"),
    }
}

fn shown<T: Debug>(outcome: Result<T>) -> Result<String> {
    outcome.map(|value| format!("{value:?}"))
}

fn of_guest(rest: &[u32]) -> Vec<u8> {
    [encoded(&guest()), words(rest)].concat()
}

#[test]
fn every_call_is_laid_out_as_the_protocol_says() {
    let version = Version {
        major: 12,
        minor: 9,
        release: 1,
    };
    let number = 12_009_001_u64.to_be_bytes().to_vec();
    let text = |value: [u8; 4]| [words(&[4]), value.to_vec()].concat();
    let full = DiskError {
        target: "vda1".into(),
        code: DiskErrorCode::NO_SPACE,
    };
    let rows = [
        row(
            157,
            vec![],
            number.clone(),
            |c| shown(c.library_version()),
            &version,
        ),
        row(
            4,
            vec![],
            number,
            |c| shown(c.hypervisor_version()),
            &version,
        ),
        row(
            273,
            words(&[1, 0]),
            [words(&[1]), of_guest(&[1])].concat(),
            |c| shown(c.domains()),
            &[guest()],
        ),
        row(
            24,
            vec![7; 16],
            of_guest(&[]),
            |c| shown(c.domain(guest().uuid)),
            &guest(),
        ),
        row(
            212,
            of_guest(&[0]),
            words(&[3, 5]),
            |c| shown(c.status(&guest())),
            &DomainStatus::PAUSED_BY_DISK_ERROR,
        ),
        row(
            263,
            of_guest(&[256, 0]),
            [words(&[1]), text(*b"vda1"), words(&[2, 1])].concat(),
            |c| shown(c.disk_errors(&guest())),
            &[full],
        ),
        row(
            15,
            of_guest(&[]),
            words(&[1]),
            |c| shown(c.autostart(&guest())),
            &true,
        ),
        row(
            29,
            of_guest(&[1]),
            vec![],
            |c| shown(c.set_autostart(&guest(), true)),
            &(),
        ),
        row(
            14,
            of_guest(&[2]),
            text(*b"<a/>"),
            |c| shown(c.xml(&guest(), XmlFlags::INACTIVE)),
            &"<a/>",
        ),
        row(
            350,
            [text(*b"<a/>"), words(&[1])].concat(),
            of_guest(&[]),
            |c| shown(c.define("<a/>")),
            &guest(),
        ),
        row(
            7,
            vec![],
            text(*b"<c/>"),
            |c| shown(c.capabilities()),
            &"<c/>",
        ),
        row(
            342,
            [
                words(&[0, 1]),
                text(*b"i686"),
                words(&[1]),
                text(*b"virt"),
                words(&[1]),
                text(*b"qemu"),
                words(&[0]),
            ]
            .concat(),
            text(*b"<b/>"),
            |c| shown(c.domain_capabilities("i686", "virt", "qemu")),
            &"<b/>",
        ),
        row(
            231,
            of_guest(&[0b10_0101]),
            vec![],
            |c| {
                let flags = UndefineFlags::MANAGED_SAVE | UndefineFlags::NVRAM | UndefineFlags::TPM;
                shown(c.undefine(&guest(), flags))
            },
            &(),
        ),
        row(
            196,
            of_guest(&[1]),
            of_guest(&[]),
            |c| shown(c.start(&guest(), StartFlags::PAUSED)),
            &guest(),
        ),
        row(
            258,
            of_guest(&[1]),
            vec![],
            |c| shown(c.shutdown(&guest(), ShutdownFlags::ACPI_POWER_BUTTON)),
            &(),
        ),
        row(
            27,
            of_guest(&[2]),
            vec![],
            |c| shown(c.reboot(&guest(), RebootFlags::GUEST_AGENT)),
            &(),
        ),
        row(
            234,
            of_guest(&[2]),
            vec![],
            |c| shown(c.destroy(&guest(), DestroyFlags::REMOVE_LOGS)),
            &(),
        ),
        row(
            245,
            of_guest(&[0]),
            vec![],
            |c| shown(c.reset(&guest())),
            &(),
        ),
        row(
            28,
            of_guest(&[]),
            vec![],
            |c| shown(c.resume(&guest())),
            &(),
        ),
        row(
            251,
            [of_guest(&[]), text(*b"vda1"), words(&[5, 6, 0b101])].concat(),
            vec![],
            |c| {
                let bytes = 5 << 32 | 6;
                shown(c.grow_disk(&guest(), "vda1", bytes))
            },
            &(),
        ),
        Row {
            program: QEMU,
            ..row(
                3,
                [of_guest(&[]), text(*b"{  }"), words(&[2, 0])].concat(),
                [words(&[1]), text(*b"[42]")].concat(),
                |c| shown(c.agent_command(&guest(), "{  }", Duration::from_secs(2))),
                &Some("[42]"),
            )
        },
    ];
    let script: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.program,
                row.number,
                row.request.clone(),
                row.answer.clone(),
            )
        })
        .collect();
    let (connection, daemon) = connect(&Options::default(), move |daemon| {
        for (program, number, request, answer) in script {
            let call = daemon.expect(number);
            assert_eq!(call.header.program, program, "procedure {number}");
            assert_eq!(call.payload, request, "procedure {number}");
            daemon.reply(&call, &answer);
        }
    });
    for row in &rows {
        assert_eq!(
            (row.call)(&connection).as_ref(),
            Ok(&row.outcome),
            "procedure {}",
            row.number
        );
    }
    daemon.join().unwrap();
}
