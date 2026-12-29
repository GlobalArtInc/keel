#[cfg(not(test))]
pub(crate) fn before(_: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(crate) use planned::before;

#[cfg(test)]
pub(crate) mod planned {
    use std::cell::RefCell;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    #[derive(Default)]
    struct Plan {
        seen: Vec<String>,
        crash_at: Option<usize>,
        is_full: bool,
        between: Option<(usize, Box<dyn FnOnce()>)>,
    }

    struct Crash;

    thread_local! {
        static PLAN: RefCell<Plan> = RefCell::default();
    }

    pub(crate) fn before(step: &str) -> io::Result<()> {
        let between = PLAN.with_borrow_mut(|plan| {
            let place = plan.seen.len();
            plan.between.take_if(|(at, _)| *at == place)
        });
        if let Some((_, act)) = between {
            act();
        }
        let (crashes, is_full) = PLAN.with_borrow_mut(|plan| {
            let crashes = plan.crash_at == Some(plan.seen.len());
            if !crashes {
                plan.seen.push(step.to_owned());
            }
            (crashes, plan.is_full)
        });
        if crashes {
            resume_unwind(Box::new(Crash));
        }
        if is_full
            && ["make", "write", "link"]
                .iter()
                .any(|kind| step.starts_with(kind))
        {
            return Err(io::ErrorKind::StorageFull.into());
        }
        Ok(())
    }

    pub(crate) fn fill_the_disk(is_full: bool) {
        PLAN.with_borrow_mut(|plan| plan.is_full = is_full);
    }

    pub(crate) fn steps_of<T>(job: impl FnOnce() -> T) -> (T, Vec<String>) {
        PLAN.with_borrow_mut(|plan| plan.seen.clear());
        let done = job();
        (done, PLAN.with_borrow(|plan| plan.seen.clone()))
    }

    pub(crate) fn act_before(step: usize, act: impl FnOnce() + 'static) {
        PLAN.with_borrow_mut(|plan| {
            plan.seen.clear();
            plan.between = Some((step, Box::new(act)));
        });
    }

    pub(crate) fn crash_before(step: usize, job: impl FnOnce()) {
        PLAN.with_borrow_mut(|plan| {
            plan.seen.clear();
            plan.crash_at = Some(step);
        });
        let done = catch_unwind(AssertUnwindSafe(job));
        PLAN.with_borrow_mut(|plan| plan.crash_at = None);
        match done {
            Ok(()) => panic!("there is no step {step}"),
            Err(cause) if cause.is::<Crash>() => {}
            Err(cause) => resume_unwind(cause),
        }
    }
}
