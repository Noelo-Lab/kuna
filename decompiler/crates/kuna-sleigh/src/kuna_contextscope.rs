//! Context transactions for speculative decoding, preserving values and write boundaries,
//! and snapshots of the context a host puts back between decodes.

use std::cell::RefCell;

use kuna_base::error::KunaResult;

use crate::globalcontext::{ContextCache, ContextDatabase};

/// Decode against a private copy; restore the original database and cache on
/// drop, unless the caller commits the scope. Nested scopes restore their parent.
pub struct ContextScope<'a> {
    database: &'a RefCell<Box<dyn ContextDatabase>>,
    cache: &'a RefCell<ContextCache>,
    saved: Option<(Box<dyn ContextDatabase>, ContextCache)>,
}

impl<'a> ContextScope<'a> {
    pub(crate) fn new(
        database: &'a RefCell<Box<dyn ContextDatabase>>,
        cache: &'a RefCell<ContextCache>,
    ) -> Self {
        let private = database.borrow().clone_for_speculation();
        let saved_cache = cache.borrow().clone();
        let original = database.replace(private);
        Self {
            database,
            cache,
            saved: Some((original, saved_cache)),
        }
    }

    /// Prevent translation from changing one variable inside this scope. Other
    /// commits, such as Thumb IT state needed by subsequent instructions, remain enabled.
    pub fn protect_variable(&self, name: &[u8]) -> KunaResult<()> {
        let var = self.database.borrow().get_variable(name)?;
        let word = var.get_word() as usize;
        let mut cache = self.cache.borrow_mut();
        let mask = cache.set_write_mask(word, u32::MAX);
        cache.set_write_mask(word, mask & !(var.get_mask() << var.get_shift()));
        Ok(())
    }

    /// Temporarily probe the context from before this scope's walk. Dropping
    /// the returned scope restores the current speculative database and cache.
    pub fn probe_original(&self) -> ContextScope<'_> {
        let (database, cache) = self.saved.as_ref().unwrap();
        let saved = (
            self.database.replace(database.clone_for_speculation()),
            self.cache.replace(cache.clone()),
        );
        ContextScope {
            database: self.database,
            cache: self.cache,
            saved: Some(saved),
        }
    }

    /// Keep this scope's database and cache changes.
    pub fn commit(mut self) {
        self.saved = None;
    }
}

impl Drop for ContextScope<'_> {
    fn drop(&mut self) {
        if let Some((database, cache)) = self.saved.take() {
            self.database.replace(database);
            self.cache.replace(cache);
        }
    }
}

/// Rolls back decoder context commits without copying untouched database entries,
/// unless [`Self::commit`] keeps them.
/// Only decode operations and cache policy changes are allowed inside this scope;
/// use ContextScope when changing defaults, registration or tracked registers.
pub struct DecodeContextScope<'a> {
    database: &'a RefCell<Box<dyn ContextDatabase>>,
    cache: &'a RefCell<ContextCache>,
    saved_cache: Option<ContextCache>,
}

impl<'a> DecodeContextScope<'a> {
    pub(crate) fn new(
        database: &'a RefCell<Box<dyn ContextDatabase>>,
        cache: &'a RefCell<ContextCache>,
    ) -> Self {
        let saved_cache = Some(cache.borrow().clone());
        database.borrow_mut().begin_decode_context();
        Self {
            database,
            cache,
            saved_cache,
        }
    }

    /// Prevent translation from writing a variable while preserving other masks.
    pub fn protect_variable(&self, name: &[u8]) -> KunaResult<()> {
        let var = self.database.borrow().get_variable(name)?;
        let word = var.get_word() as usize;
        let mut cache = self.cache.borrow_mut();
        let mask = cache.set_write_mask(word, u32::MAX);
        cache.set_write_mask(word, mask & !(var.get_mask() << var.get_shift()));
        Ok(())
    }

    /// Keep this scope's writes, subject to any enclosing scope.
    pub(crate) fn commit(mut self) {
        self.saved_cache = None;
        self.database.borrow_mut().commit_decode_context();
    }
}

impl Drop for DecodeContextScope<'_> {
    fn drop(&mut self) {
        if let Some(cache) = self.saved_cache.take() {
            self.database.borrow_mut().rollback_decode_context();
            self.cache.replace(cache);
        }
    }
}

/// A copy of a translator's context database and its cache, which
/// [`crate::sleigh::Sleigh::kuna_restore_context`] puts back: the context
/// values, write boundaries and tracked registers a decode reads, as they stood
/// when [`crate::sleigh::Sleigh::kuna_context_snapshot`] took it. The copy
/// stays, so it can be put back again.
pub struct ContextSnapshot {
    database: Box<dyn ContextDatabase>,
    cache: ContextCache,
}

impl ContextSnapshot {
    pub(crate) fn of(
        database: &RefCell<Box<dyn ContextDatabase>>,
        cache: &RefCell<ContextCache>,
    ) -> Self {
        Self {
            database: database.borrow().clone_for_speculation(),
            cache: cache.borrow().clone(),
        }
    }

    /// Replace `database` and `cache` with copies of this snapshot's.
    pub(crate) fn restore(
        &self,
        database: &RefCell<Box<dyn ContextDatabase>>,
        cache: &RefCell<ContextCache>,
    ) {
        database.replace(self.database.clone_for_speculation());
        cache.replace(self.cache.clone());
    }
}

impl Clone for ContextSnapshot {
    fn clone(&self) -> Self {
        Self {
            database: self.database.clone_for_speculation(),
            cache: self.cache.clone(),
        }
    }
}
