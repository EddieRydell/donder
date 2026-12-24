//! Standalone application queries for tooling. Live handles on a thread
//! share one native database so two independently bound calls can fuse.
//! Dropping the last handle releases the database and its external values.
use super::application::{Applications, Arguments, Bound, Call};
use crate::{LiveWords, ProgramConstants, TargetError, lower::Database, show::Binding};
use donder_language::{AutomationMapping, AutomationSource, surface::Invocation, values::Color};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Default)]
struct Session {
    db: Database,
    apps: Applications,
}

thread_local! {
    static SESSION:RefCell<Weak<RefCell<Session>>>=const{RefCell::new(Weak::new())};
}

#[derive(Clone)]
pub struct Residual {
    session: Rc<RefCell<Session>>,
    call: Bound,
}
impl Residual {
    /// Reduce a standalone application. Signal ports remain open.
    pub fn apply(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> Result<Self, TargetError> {
        Self::partial(invocation, constants, live, &[])
    }

    /// Leave the listed argument positions dynamic, in declaration order.
    pub fn partial(
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
        dynamic: &[usize],
    ) -> Result<Self, TargetError> {
        let drivers = invocation.automation();
        let invalid_live = drivers.iter().any(|a| match a.source {
            AutomationSource::Live(i) if a.mapping != AutomationMapping::LiveMarks => live
                .get(usize::from(i))
                .is_none_or(|word| word.value.checked_add(2).is_none()),
            _ => false,
        });
        let invalid_dynamic = dynamic.iter().any(|&i| {
            i >= invocation.params().values().len()
                || drivers.iter().any(|a| usize::from(a.param_index) == i)
        });
        if invalid_live || invalid_dynamic {
            return Err(TargetError::Arguments);
        }

        let session = SESSION.with(|last| {
            let mut slot = last.borrow_mut();
            slot.upgrade().unwrap_or_else(|| {
                let s = Rc::new(RefCell::new(Session::default()));
                *slot = Rc::downgrade(&s);
                s
            })
        });
        let request = Call::new(Binding {
            invocation,
            constants,
            live: live.iter().map(|w| w.fields(|x| x)).collect(),
        });
        let call = {
            let Session { db, apps } = &mut *session.borrow_mut();
            apps.bind(db, &request, Arguments::new(&request, dynamic))
        };
        Ok(Self { call, session })
    }
    pub fn inputs(&self) -> usize {
        self.call.body.inputs as usize
    }
    /// The output when every input supplies black.
    pub fn black_input_color(&self) -> Option<Color> {
        self.session.borrow_mut().db.on_black(&self.call)
    }
    /// A constant output assuming the open signals have finite channels.
    pub fn constant_color(&self) -> Option<Color> {
        self.session.borrow_mut().db.finite_color(&self.call)
    }
    pub fn direct_input(&self) -> Option<usize> {
        self.session.borrow().db.direct(self.call.body)
    }
    pub fn with_black_input(&self, input: usize) -> Self {
        assert!(input < self.inputs());
        let call = self
            .session
            .borrow_mut()
            .db
            .black(&self.call, Some(input as u32));
        Self {
            session: self.session.clone(),
            call,
        }
    }
    pub fn fuse_input(&self, input: usize, upstream: &Self) -> Option<Self> {
        if input >= self.inputs() {
            return None;
        }
        assert!(Rc::ptr_eq(&self.session, &upstream.session));
        let call = self
            .session
            .borrow_mut()
            .db
            .fuse(&self.call, input as u32, &upstream.call)?;
        Some(Self {
            session: self.session.clone(),
            call,
        })
    }
    pub(crate) fn lower_for(
        &self,
        target: &crate::VmTarget,
    ) -> Result<crate::Lowered, crate::LowerError> {
        let db = &mut self.session.borrow_mut().db;
        let projected = db.project(&self.call);
        let choices = db.implementations(projected.body);
        Ok(crate::Lowered {
            program: crate::vm::cost::standalone::minimum_for(&choices, target)?.encode(),
            values: projected.values,
        })
    }
}
