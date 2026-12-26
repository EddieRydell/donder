//! Standalone application queries for tooling. Live handles on a thread
//! share one native database so two independently bound calls can fuse.
//! Dropping the last handle releases the database and its external values.
use crate::ir::bind::{self, BoundCall};
use crate::{LiveWords, ProgramConstants, TargetError, lower::Database, show::Binding};
use donder_language::{AutomationMapping, AutomationSource, surface::Invocation, values::Color};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

thread_local! {
    static SESSION: RefCell<Weak<RefCell<Database>>> = const { RefCell::new(Weak::new()) };
}

#[derive(Clone)]
pub struct Residual {
    session: Rc<RefCell<Database>>,
    call: BoundCall,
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
                let s = Rc::new(RefCell::new(Database::default()));
                *slot = Rc::downgrade(&s);
                s
            })
        });
        let call = session.borrow_mut().bind_call(
            Binding {
                invocation,
                constants,
                live: live.iter().map(|w| w.fields(|x| x)).collect(),
            },
            dynamic,
        );
        Ok(Self { call, session })
    }

    pub fn inputs(&self) -> usize {
        self.call.arity as usize
    }

    /// The output when every input supplies black.
    pub fn black_input_color(&self) -> Option<Color> {
        let mut db = self.session.borrow_mut();
        let dark = bind::supply_black(&mut db.arena, &self.call, -1);
        bind::observed_color(&db.arena, &dark)
    }

    /// A constant output assuming the open signals have finite channels.
    pub fn constant_color(&self) -> Option<Color> {
        let db = self.session.borrow();
        bind::finite_color(&db.arena, &self.call)
    }

    pub fn direct_input(&self) -> Option<usize> {
        let db = self.session.borrow();
        bind::direct_port(&db.arena, self.call.root)
    }

    pub fn with_black_input(&self, input: usize) -> Self {
        assert!(input < self.inputs());
        let call = bind::supply_black(
            &mut self.session.borrow_mut().arena,
            &self.call,
            input as i32,
        );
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
        let call = bind::fuse(
            &mut self.session.borrow_mut().arena,
            &self.call,
            input,
            &upstream.call,
        )?;
        Some(Self {
            session: self.session.clone(),
            call,
        })
    }

    pub(crate) fn lower_for(
        &self,
        target: &crate::VmTarget,
    ) -> Result<crate::Lowered, crate::LowerError> {
        let mut db = self.session.borrow_mut();
        let db = &mut *db;
        let packaged = bind::package(&mut db.arena, &self.call, &mut db.bind_cache);
        let values = packaged
            .values
            .into_iter()
            .map(|c| {
                c.ty.bind_value(c.value)
                    .unwrap_or_else(|| unreachable!("invalid prepared argument"))
            })
            .collect();
        let body = crate::lower::Body {
            root: packaged.root,
            env: packaged.env,
            inputs: packaged.arity,
        };
        let choices = db.implementations(body, None);
        Ok(crate::Lowered {
            program: crate::vm::cost::standalone::minimum_for(&mut db.eg, &choices, target)?
                .encode(&db.eg),
            values,
        })
    }
}
