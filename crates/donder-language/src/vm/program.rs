//! Programs as playback admits them, and programs bound to values.
//! An effect is a program with no signal inputs; an operator samples its
//! inputs.
use crate::Shared as Arc;
use crate::vm::BytecodeProgram;
use crate::{BindingError, BoundParams, Value};
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    bytecode: BytecodeProgram,
    /// The signals it samples; an effect's program samples none.
    inputs: usize,
}

/// A program bound to its parameter values.
#[derive(Clone, Debug)]
pub struct BoundProgram {
    program: Arc<Program>,
    params: BoundParams,
}

impl Program {
    pub fn new(bytecode: BytecodeProgram, inputs: usize) -> Result<Self, BindingError> {
        if bytecode.query_end > bytecode.target_end
            || usize::from(bytecode.target_end) > bytecode.code.len()
            || bytecode.code.len() > usize::from(u16::MAX)
            || usize::from(bytecode.depth) > crate::vm::MAX_DEPTH as usize
        {
            return Err(BindingError {
                message: "invalid program boundaries".into(),
            });
        }
        Ok(Self { bytecode, inputs })
    }
    pub fn inputs(&self) -> usize {
        self.inputs
    }
    pub fn bytecode(&self) -> &BytecodeProgram {
        &self.bytecode
    }
    pub fn bind(self, values: Vec<Value>) -> Result<BoundProgram, BindingError> {
        let params = BoundParams::bind_values(&self.bytecode.params, values)?;
        Ok(BoundProgram {
            program: Arc::new(self),
            params,
        })
    }
}
impl BoundProgram {
    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    pub fn params(&self) -> &BoundParams {
        &self.params
    }
}
