//! Gotos and labels, following `lparser.c`. Each goto reserves a dead
//! `CLOSE` after its jump; resolution swaps them when the jump leaves
//! variables that need closing.

use alloc::vec::Vec;

use crate::lex::{SyntaxError, push_decimal};

use super::opcodes::{OpCode, create_abck};
use super::{BREAK, BlockCnt, CResult, Compiler, LabelDesc, SHRT_MAX};

impl<'a> Compiler<'a> {
    /// Creates the jump and its close placeholder (`newgotoentry`).
    pub(super) fn newgotoentry(&mut self, name: &'a [u8], line: u32) -> CResult {
        let pc = self.jump();
        self.code_abc(OpCode::Close, 0, 1, 0);
        self.check_grow(self.gotos.len(), SHRT_MAX, "labels/gotos")?;
        self.gotos.push(LabelDesc {
            name,
            pc,
            line,
            nactvar: self.fs().nactvar,
            close: false,
        });
        Ok(())
    }

    /// Creates a label (`createlabel`). End labels and the implicit break
    /// label are outside the scope of the block's locals.
    pub(super) fn createlabel(&mut self, name: &'a [u8], line: u32, last: bool) -> CResult {
        self.check_grow(self.labels.len(), SHRT_MAX, "labels/gotos")?;
        let pc = self.getlabel();
        let nactvar = if last || name == BREAK {
            self.fs().blocks.last().expect("no block").nactvar
        } else {
            self.fs().nactvar
        };
        self.labels.push(LabelDesc {
            name,
            pc,
            line,
            nactvar,
            close: false,
        });
        Ok(())
    }

    /// Checks all active labels in this function (`checkrepeated`).
    pub(super) fn checkrepeated(&self, name: &[u8]) -> CResult {
        if let Some(lb) = self.labels[self.fs().firstlabel..]
            .iter()
            .find(|lb| lb.name == name)
        {
            let mut msg = Vec::from(b"label '".as_slice());
            msg.extend_from_slice(name);
            msg.extend_from_slice(b"' already defined on line ");
            push_decimal(&mut msg, lb.line);
            return Err(self.sem_error(&msg));
        }
        Ok(())
    }

    /// Resolves one goto and removes it (`closegoto`, `jumpscopeerror`).
    fn closegoto(&mut self, g: usize, label: LabelDesc<'a>, bup: bool) -> CResult {
        let gt = self.gotos[g];
        if gt.nactvar < label.nactvar {
            let name = self.getlocalvardesc(gt.nactvar).name.unwrap_or(b"*");
            let mut msg = Vec::from(b"<goto ".as_slice());
            msg.extend_from_slice(gt.name);
            msg.extend_from_slice(b"> at line ");
            push_decimal(&mut msg, gt.line);
            msg.extend_from_slice(b" jumps into the scope of '");
            msg.extend_from_slice(name);
            msg.push(b'\'');
            return Err(self.sem_error(&msg));
        }
        let mut pc = gt.pc;
        if gt.close || (label.nactvar < gt.nactvar && bup) {
            let stklevel = self.reglevel(label.nactvar);
            let jump = *self.instruction(pc);
            *self.instruction(pc + 1) = jump;
            *self.instruction(pc) = create_abck(OpCode::Close, stklevel, 0, 0, 0);
            pc += 1;
        }
        self.patchlist(pc, label.pc)?;
        self.gotos.remove(g);
        Ok(())
    }

    /// Resolves the block's gotos and exports unmatched ones to its parent
    /// (`solvegotos`, including `movegotosout`). Variable descriptors must
    /// remain available until this finishes, even for locals leaving scope.
    pub(super) fn solvegotos(&mut self, bl: &BlockCnt) -> CResult {
        let outlevel = self.reglevel(bl.nactvar);
        let mut g = bl.firstgoto;
        while g < self.gotos.len() {
            let gt = self.gotos[g];
            let label = self.labels[bl.firstlabel..]
                .iter()
                .find(|lb| lb.name == gt.name)
                .copied();
            if let Some(label) = label {
                self.closegoto(g, label, bl.upval)?;
            } else {
                if bl.upval && self.reglevel(gt.nactvar) > outlevel {
                    self.gotos[g].close = true;
                }
                self.gotos[g].nactvar = bl.nactvar;
                g += 1;
            }
        }
        self.labels.truncate(bl.firstlabel);
        Ok(())
    }

    /// Reports an unresolved goto at function exit (`undefgoto`).
    pub(super) fn undefgoto(&self, g: usize) -> SyntaxError {
        let gt = self.gotos[g];
        let mut msg = Vec::from(b"no visible label '".as_slice());
        msg.extend_from_slice(gt.name);
        msg.extend_from_slice(b"' for <goto> at line ");
        push_decimal(&mut msg, gt.line);
        self.sem_error(&msg)
    }
}
