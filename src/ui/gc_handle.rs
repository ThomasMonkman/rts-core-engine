//! An engine object's id as its script object holds it, for interface
//! objects that live as long as their script object (as moho's do): the
//! collector dropping the [`GcHandle`] queues the id on its [`Collected`],
//! and the owner removes the object the next time it is reached. FAF keeps
//! some of these only in weak-valued `TrashBag`s (its cursor decals), so
//! without this a collected object would stay drawn with nothing left to
//! move or destroy it.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::prelude::*;

/// Ids whose script object was collected, not yet removed by their owner.
#[derive(Clone, Default)]
pub struct Collected(Rc<RefCell<Vec<u32>>>);

impl Collected {
    /// The ids collected since the last call.
    pub fn take(&self) -> Vec<u32> {
        std::mem::take(&mut *self.0.borrow_mut())
    }

    pub fn handle(&self, id: u32) -> GcHandle {
        GcHandle { id, collected: self.clone() }
    }
}

/// The userdata a script object keeps its engine id in.
pub struct GcHandle {
    pub id: u32,
    collected: Collected,
}

impl Drop for GcHandle {
    fn drop(&mut self) {
        // Runs inside the collector, so only the queue is touched; it is
        // never borrowed across a Lua call, so the borrow can't fail.
        if let Ok(mut c) = self.collected.0.try_borrow_mut() {
            c.push(self.id);
        }
    }
}

impl LuaUserData for GcHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        crate::engine::api::nil_metatable::add_nil_index(methods);
    }
}
