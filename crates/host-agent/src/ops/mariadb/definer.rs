use std::io::{self, Read};
use std::ops::Range;

const BUFFER: usize = 64 * 1024;
const WINDOW: usize = 2 * 1024;
const FIRST: [&[u8]; 2] = [
    b"/*M!999999\\- enable the sandbox mode */",
    b"/*!999999\\- enable the sandbox mode */",
];
const WORD: &[u8] = b"DEFINER=";
const OPENINGS: [&[u8]; 5] = [
    b"CREATE ",
    b"/*!50013 ",
    b"/*!50003 CREATE*/ /*!50017 ",
    b"/*!50003 CREATE*/ /*!50020 ",
    b"/*!50106 CREATE*/ /*!50117 ",
];
const FUNCTIONS: [&[u8]; 4] = [
    b" FUNCTION ",
    b" AGGREGATE FUNCTION ",
    b"*/ /*!50003 FUNCTION ",
    b"*/ /*!50003 TRIGGER ",
];

#[derive(Clone, Copy)]
enum At {
    First,
    Start,
    Opening { left: usize, definer: usize },
    Rest,
}

pub(super) struct WithoutDefiners<R> {
    source: R,
    buffer: Vec<u8>,
    from: usize,
    to: usize,
    ended: bool,
    at: At,
    functions: bool,
}

impl<R: Read> WithoutDefiners<R> {
    pub(super) fn new(source: R) -> Self {
        Self {
            source,
            buffer: vec![0; BUFFER],
            from: 0,
            to: 0,
            ended: false,
            at: At::First,
            functions: false,
        }
    }

    pub(super) fn functions(&self) -> bool {
        self.functions
    }

    fn ahead(&self) -> &[u8] {
        &self.buffer[self.from..self.to]
    }

    fn lacks(&self) -> bool {
        let needed = match self.at {
            At::First | At::Start => WINDOW,
            At::Opening { .. } => 0,
            At::Rest => 1,
        };
        !self.ended && self.ahead().len() < needed
    }

    fn more(&mut self) -> io::Result<()> {
        self.buffer.copy_within(self.from..self.to, 0);
        self.to -= self.from;
        self.from = 0;
        let read = loop {
            match self.source.read(&mut self.buffer[self.to..]) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                read => break read?,
            }
        };
        self.to += read;
        self.ended = read == 0;
        Ok(())
    }

    fn pass(&mut self, out: &mut [u8], most: usize) -> usize {
        let taken = most.min(out.len());
        out[..taken].copy_from_slice(&self.buffer[self.from..self.from + taken]);
        self.from += taken;
        taken
    }
}

impl<R: Read> Read for WithoutDefiners<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < out.len() {
            if self.lacks() {
                if filled > 0 {
                    break;
                }
                self.more()?;
                continue;
            }
            match self.at {
                At::First => {
                    let ahead = self.ahead();
                    let line = FIRST.iter().find(|line| ahead.starts_with(line));
                    self.at = line.map_or(At::Start, |line| At::Opening {
                        left: 0,
                        definer: line.len(),
                    });
                }
                At::Start => {
                    let ahead = self.ahead();
                    let line = &ahead[..ahead.len().min(WINDOW)];
                    let Some(found) = definer(line) else {
                        self.at = At::Rest;
                        continue;
                    };
                    let after = &line[found.end..];
                    let function = FUNCTIONS.iter().any(|word| after.starts_with(word));
                    self.functions |= function;
                    self.at = At::Opening {
                        left: found.start,
                        definer: found.len(),
                    };
                }
                At::Opening { left: 0, definer } => {
                    self.from += definer;
                    self.at = At::Rest;
                }
                At::Opening { left, definer } => {
                    let taken = self.pass(&mut out[filled..], left);
                    filled += taken;
                    self.at = At::Opening {
                        left: left - taken,
                        definer,
                    };
                }
                At::Rest => {
                    let ahead = self.ahead();
                    if ahead.is_empty() {
                        break;
                    }
                    let end = ahead.iter().position(|byte| *byte == b'\n');
                    let line = end.map_or(ahead.len(), |end| end + 1);
                    let taken = self.pass(&mut out[filled..], line);
                    filled += taken;
                    if end.is_some() && taken == line {
                        self.at = At::Start;
                    }
                }
            }
        }
        Ok(filled)
    }
}

fn definer(line: &[u8]) -> Option<Range<usize>> {
    let start = OPENINGS
        .iter()
        .find(|opening| line.starts_with(opening))?
        .len();
    let account = line.get(start..)?.strip_prefix(WORD)?;
    let mut length = quoted(account)?;
    if account.get(length) == Some(&b'@') {
        length += 1;
        length += quoted(account.get(length..)?)?;
    }
    Some(start..start + WORD.len() + length)
}

fn quoted(text: &[u8]) -> Option<usize> {
    let quote = *text.first()?;
    if !matches!(quote, b'`' | b'"') {
        return None;
    }
    let mut at = 1;
    loop {
        match text.get(at)? {
            b'\n' => return None,
            byte if *byte == quote => {
                if text.get(at + 1)? != &quote {
                    return Some(at + 1);
                }
                at += 2;
            }
            _ => at += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMPED: &str = r#") ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COMMENT='line one\nCREATE DEFINER=`x`@`y` two';
INSERT INTO `t` VALUES
(2,'/*!50013 DEFINER=`x`@`y` SQL SECURITY DEFINER */'),
(1,'first\nCREATE DEFINER=`x`@`y` PROCEDURE');
DELIMITER ;;
/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW
BEGIN
  INSERT INTO log VALUES (NEW.a);
END
*/;;
/*!50106 CREATE*/ /*!50117 DEFINER=`root`@`localhost`*/ /*!50106 EVENT `e` ON SCHEDULE EVERY 1 SECOND ON COMPLETION NOT PRESERVE ENABLE DO INSERT INTO log VALUES ('tick')
*/ ;;
CREATE DEFINER=`root`@`localhost` FUNCTION `f`() RETURNS int(11)
    READS SQL DATA
RETURN (SELECT COUNT(*) FROM t)
;;
CREATE DEFINER=`shopkeeper` PROCEDURE `by_role`()
SELECT 2
;;
CREATE DEFINER="root"@"localhost" PROCEDURE "quoted"()
BEGIN
  SELECT 1;
END
;;
CREATE DEFINER="root"@"localhost" PACKAGE BODY "pk" AS PROCEDURE x AS BEGIN SELECT 1; END; END
;;
DELIMITER ;
/*!50001 CREATE ALGORITHM=UNDEFINED */
/*!50013 DEFINER=`root`@`localhost` SQL SECURITY DEFINER */
/*!50001 VIEW `v` AS select count(0) AS `n` from `t` */;
"#;

    struct Drips<'a>(&'a [u8], usize);

    impl Read for Drips<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let read = self.1.min(self.0.len()).min(out.len());
            out[..read].copy_from_slice(&self.0[..read]);
            self.0 = &self.0[read..];
            Ok(read)
        }
    }

    fn passed(source: impl Read, step: usize) -> Vec<u8> {
        let mut filter = WithoutDefiners::new(source);
        let mut out = vec![0; step];
        let mut all = Vec::new();
        loop {
            match filter.read(&mut out).unwrap() {
                0 => return all,
                read => all.extend_from_slice(&out[..read]),
            }
        }
    }

    #[test]
    fn a_dump_loses_its_definers_and_nothing_else_wherever_its_reads_are_cut() {
        let mut clean = DUMPED.to_owned();
        for (definer, times) in [
            ("DEFINER=`root`@`localhost`", 4),
            ("DEFINER=`shopkeeper`", 1),
            ("DEFINER=\"root\"@\"localhost\"", 2),
        ] {
            assert_eq!(clean.matches(definer).count(), times, "{definer}");
            clean = clean.replace(definer, "");
        }
        for drip in [1, 7, 61, WINDOW + 1, BUFFER] {
            for step in [1, 13, BUFFER] {
                let passed = passed(Drips(DUMPED.as_bytes(), drip), step);
                assert_eq!(String::from_utf8(passed).unwrap(), clean, "{drip} {step}");
            }
        }
    }

    #[test]
    fn a_dump_loses_the_line_that_only_turns_the_sandbox_on_and_only_at_its_start() {
        for line in FIRST {
            let line = std::str::from_utf8(line).unwrap();
            let clean = format!(" \nSELECT 1;\n{line}\n");
            for drip in [1, 7, BUFFER] {
                let passed = passed(Drips(format!("{line}{clean}").as_bytes(), drip), 13);
                assert_eq!(String::from_utf8(passed).unwrap(), clean, "{drip}");
            }
        }
    }

    #[test]
    fn a_function_and_a_trigger_are_told_from_what_else_has_a_definer() {
        for (line, function) in [
            (
                "CREATE DEFINER=`a`@`b` FUNCTION `f`() RETURNS int(11)",
                true,
            ),
            (
                "CREATE DEFINER=`a`@`b` AGGREGATE FUNCTION `f`(x INT) RETURNS int(11)",
                true,
            ),
            (
                "/*!50003 CREATE*/ /*!50017 DEFINER=`a`@`b`*/ /*!50003 TRIGGER t_bi BEFORE",
                true,
            ),
            (
                "/*!50003 CREATE*/ /*!50020 DEFINER=`a`@`b`*/ /*!50003 FUNCTION `f`()",
                true,
            ),
            ("CREATE DEFINER=`a`@`b` PROCEDURE `FUNCTION`()", false),
            (
                "/*!50106 CREATE*/ /*!50117 DEFINER=`a`@`b`*/ /*!50106 EVENT `e` ON",
                false,
            ),
            ("('CREATE DEFINER=`a`@`b` FUNCTION `f`()'),", false),
        ] {
            let dump = format!("SET NAMES utf8mb4;\n{line}\nSELECT 1;\n");
            let mut filter = WithoutDefiners::new(dump.as_bytes());
            io::copy(&mut filter, &mut io::sink()).unwrap();
            assert_eq!(filter.functions(), function, "{line}");
        }
    }

    #[test]
    fn a_long_value_keeps_the_word_and_the_line_after_it_is_a_line_again() {
        let value = format!(
            "INSERT INTO `t` VALUES ('{}CREATE DEFINER=`a`@`b` ",
            "x".repeat(3 * BUFFER - 40)
        );
        let dump = format!("{value}');\nCREATE DEFINER=`a``b`@`%` PROCEDURE `p`()\n");
        let clean = format!("{value}');\nCREATE  PROCEDURE `p`()\n");
        for drip in [WINDOW - 1, BUFFER] {
            let passed = passed(Drips(dump.as_bytes(), drip), 4096);
            assert!(passed == clean.as_bytes(), "{drip}");
        }
    }

    #[test]
    fn an_account_is_taken_out_up_to_the_window_wherever_the_reads_are_cut() {
        let around = "CREATE DEFINER=``@`h` ".len();
        let line = |length| format!("CREATE DEFINER=`{}`@`h` PROCEDURE\n", "a".repeat(length));
        let longest = line(WINDOW - around);
        let longer = line(WINDOW - around + 1);
        for drip in [1, 7, WINDOW - 1, WINDOW, WINDOW + 1, BUFFER] {
            let taken = passed(Drips(longest.as_bytes(), drip), 64);
            assert!(taken == b"CREATE  PROCEDURE\n", "{drip}");
            let kept = passed(Drips(longer.as_bytes(), drip), 64);
            assert!(kept == longer.as_bytes(), "{drip}");
        }
    }

    #[test]
    fn an_account_in_another_form_stays_for_the_server_to_refuse() {
        for line in [
            "CREATE DEFINER=root@localhost PROCEDURE `p`()\n",
            "CREATE DEFINER='root'@'localhost' PROCEDURE `p`()\n",
            "CREATE DEFINER=`root`@localhost PROCEDURE `p`()\n",
            "CREATE DEFINER=`root\n`@`localhost` PROCEDURE `p`()\n",
            "CREATE  DEFINER=`root`@`localhost` PROCEDURE `p`()\n",
            " CREATE DEFINER=`root`@`localhost` PROCEDURE `p`()\n",
            "CREATE DEFINER=`root`",
            &format!("CREATE DEFINER=`{}`@`h` PROCEDURE\n", "a".repeat(WINDOW)),
        ] {
            assert_eq!(passed(line.as_bytes(), 64), line.as_bytes(), "{line}");
        }
    }
}
