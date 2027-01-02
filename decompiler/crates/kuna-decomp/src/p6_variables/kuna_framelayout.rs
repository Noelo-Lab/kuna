//! (kuna `--assert`) Which stack object each byte of a frame and each address into it belongs
//! to, and whether resizing one local changed that for any other.
//!
//! A `type` directive that gives a stack local another width decompiles the function again, and
//! the layout of the whole frame is recovered again with it. Nothing in that recovery promises
//! that the other locals come out as they were: an index may settle on another object, or an
//! array lose the evidence for its extent. [`Layout::of`] reads the result from the finished
//! function, and [`Layout::change`] compares it with the one before the directive.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// The first of some stack bytes and the one after the last, as signed offsets.
type Span = (i64, i64);

fn meet(one: Span, other: Span) -> bool {
    one.0 < other.1 && other.0 < one.1
}

/// The stack objects a decompiled function uses.
#[derive(Clone, Default)]
pub struct Layout {
    /// Each object a value or an address of the function is in, with its name.
    objects: BTreeMap<Span, String>,
    /// The objects whose addresses reach each instruction, through an index or a pointer.
    references: BTreeMap<Address, BTreeSet<Span>>,
}

impl FromIterator<(Span, String)> for Layout {
    fn from_iter<T: IntoIterator<Item = (Span, String)>>(objects: T) -> Layout {
        Layout { objects: objects.into_iter().collect(), references: BTreeMap::new() }
    }
}

/// The bytes a resized local had and has.
pub fn extent(at: &Address, before: int4, after: int4) -> Span {
    let start = offset(at);
    (start, start + i64::from(before.max(after)))
}

fn offset(at: &Address) -> i64 {
    let bits = at.get_space().map_or(8, |space| space.get_addr_size()) as int4 * 8; // cast: a pointer's size
    kuna_base::address::sign_extend(at.get_offset() as i64, bits - 1) // cast: a two's complement offset
}

/// `object` as a refusal names it.
fn describe(object: Span, name: &str) -> String {
    let place = format!("{}{:#x}", if object.0 < 0 { "stack - " } else { "stack + " }, object.0.unsigned_abs());
    match name {
        "" => format!("the bytes at {place}"),
        name => format!("`{name}` at {place}"),
    }
}

impl Layout {
    /// The layout of the finished `fd`, with each local at the width its C declares.
    pub fn of(arch: &Architecture, fd: &Funcdata) -> Layout {
        crate::kuna_resizedlocal::record_declared(arch, fd);
        let Some(scope) = fd.get_scope_local() else { return Layout::default() };
        let stack = scope.get_space_id().get_index();
        let on_stack = |at: &Address| at.get_space().is_some_and(|space| space.get_index() == stack);
        let storage: BTreeMap<_, _> = scope
            .named_symbol_storage()
            .into_iter()
            .filter(|(_, at, ..)| on_stack(at))
            .map(|(symbol, at, size, name)| {
                let size = crate::kuna_resizedlocal::declared_width(fd, symbol).unwrap_or(size);
                (symbol, ((offset(&at), offset(&at) + i64::from(size)), name))
            })
            .collect();
        let object = |at: &Address| {
            scope.containing_symbol_for_storage(at).and_then(|(symbol, _)| storage.get(&symbol)).cloned()
        };
        let mut layout = Layout::default();
        for vn in fd.vbank().iter_loc() {
            let Some(v) = fd.vbank().get(vn) else { continue };
            let used = v.get_def().is_some() || v.descend_iter().next().is_some();
            if used && !v.is_constant() && !v.is_annotation() && on_stack(v.get_addr()) {
                // A value may lie across several objects, and hold bytes no Symbol does.
                let (mut at, end) = (0, i64::from(v.get_size()));
                while at < end {
                    let here = v.get_addr() + at;
                    let start = offset(&here);
                    let (span, name) = object(&here).unwrap_or_else(|| {
                        let next = (at + 1..end).find(|&next| object(&(v.get_addr() + next)).is_some()).unwrap_or(end);
                        ((start, start + next - at), String::new())
                    });
                    at += (span.1 - start).max(1);
                    layout.objects.insert(span, name);
                }
            }
        }
        for (address, at) in crate::kuna_resizedlocal::frame_addresses(fd).filter(|(_, at)| on_stack(at)) {
            let (span, name) = object(&at).unwrap_or(((offset(&at), offset(&at)), String::new()));
            layout.objects.insert(span, name);
            for user in users(fd, address) {
                layout.references.entry(user).or_default().insert(span);
            }
        }
        layout
    }

    /// What `after` changed outside the bytes `resized` locals had or have. Within them an
    /// address must keep the whole object it was into.
    pub fn change(&self, after: &Layout, resized: &[Span]) -> Option<String> {
        let within = |span: Span| resized.iter().position(|bytes| bytes.0 <= span.0 && span.1 <= bytes.1);
        for (&span, name) in self.objects.iter().filter(|(span, _)| within(**span).is_none()) {
            if after.objects.contains_key(&span) {
                continue;
            }
            let bytes = span.1 - span.0;
            let other = after.objects.keys().find(|other| meet(**other, span));
            return Some(match other {
                Some(other) if other.0 == span.0 => {
                    format!("{} would change from {bytes} bytes to {}", describe(span, name), other.1 - other.0)
                }
                Some(_) => format!("the {bytes} bytes of {} would be split or joined with others", describe(span, name)),
                None => format!("{} would no longer be used", describe(span, name)),
            });
        }
        // Bytes that were part of no object may become one: a value the C spelled out is now kept.
        let taken = |span: Span| self.objects.keys().chain(resized).any(|other| meet(*other, span));
        if let Some((&span, name)) = after
            .objects
            .iter()
            .find(|(&span, _)| within(span).is_none() && !self.objects.contains_key(&span) && taken(span))
        {
            return Some(format!("{} would share bytes with another local", describe(span, name)));
        }
        let class = |span: &Span| within(*span).map_or(Ok(*span), Err);
        let classes = |objects: &BTreeSet<Span>| objects.iter().map(class).collect::<BTreeSet<_>>();
        let everywhere = |layout: &Layout| layout.references.values().flatten().map(class).collect::<BTreeSet<_>>();
        let (all_before, all_after) = (everywhere(self), everywhere(after));
        let none = BTreeSet::new();
        let users: BTreeSet<&Address> = self.references.keys().chain(after.references.keys()).collect();
        for user in users {
            let was = self.references.get(user).unwrap_or(&none);
            let is = after.references.get(user).unwrap_or(&none);
            // A value cut at the local's end takes an address to other instructions. Those must
            // at least use one the other decompile has too.
            let moved = match (was.is_empty(), is.is_empty()) {
                (false, false) => classes(was) != classes(is),
                _ => !classes(was).is_subset(&all_after) || !classes(is).is_subset(&all_before),
            };
            let cut = !is.is_empty() && was.iter().filter(|span| within(**span).is_some()).any(|span| {
                !is.iter().any(|object| object.0 <= span.0 && span.1 <= object.1)
            });
            if moved || cut {
                let names = |objects: &BTreeSet<Span>, layout: &Layout| match objects.iter().map(|object| {
                    describe(*object, layout.objects.get(object).map_or("", String::as_str))
                }).collect::<Vec<_>>() {
                    names if names.is_empty() => "no stack object".to_string(),
                    names => names.join(" and "),
                };
                return Some(format!(
                    "the stack address used at {:#x} would point into {} rather than {}",
                    user.get_offset(), names(is, after), names(was, self)
                ));
            }
        }
        None
    }
}

/// The instructions `address` reaches, through the arithmetic and the joins on its way.
fn users(fd: &Funcdata, address: VarnodeId) -> BTreeSet<Address> {
    let mut found = BTreeSet::new();
    let mut left = vec![address];
    let mut seen: BTreeSet<VarnodeId> = left.iter().copied().collect();
    while let Some(value) = left.pop() {
        let Some(v) = fd.vbank().get(value) else { continue };
        for user in v.descend_iter() {
            let Some(op) = fd.obank().get(user) else { continue };
            let passes = matches!(
                op.code(),
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL
                    | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD | OpCode::CPUI_SEGMENTOP
                    // An address kept in a local that was cut is stored and read in parts.
                    | OpCode::CPUI_SUBPIECE | OpCode::CPUI_PIECE | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT
                    | OpCode::CPUI_INT_LEFT | OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_AND
            );
            match op.get_out().filter(|_| passes) {
                Some(out) => left.extend(Some(out).filter(|&out| seen.insert(out))),
                None => {
                    found.insert(op.get_addr().clone());
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `objects`, with one instruction that points into `into`.
    fn layout(objects: &[Span], into: &[Span]) -> Layout {
        Layout {
            objects: objects.iter().map(|&span| (span, "v".to_string())).collect(),
            references: BTreeMap::from([(Address::new_invalid(), into.iter().copied().collect())]),
        }
    }

    const ARRAY: Span = (-40, -24);
    const LOCAL: Span = (-12, -8);

    #[test]
    fn the_rest_of_the_frame_must_be_as_it_was() {
        let before = layout(&[ARRAY, LOCAL], &[ARRAY]);
        let narrow = (-12, -10);
        assert_eq!(before.change(&layout(&[ARRAY, narrow, (-10, -8)], &[ARRAY]), &[LOCAL]), None);
        // A value the C spelled out is kept in bytes no object had.
        assert_eq!(before.change(&layout(&[ARRAY, LOCAL, (-20, -16)], &[ARRAY]), &[LOCAL]), None);
        let why = |after: Layout| before.change(&after, &[LOCAL]).unwrap();
        assert!(why(layout(&[(-40, -38), LOCAL], &[(-40, -38)])).contains("from 16 bytes to 2"));
        assert!(why(layout(&[(-38, -24), LOCAL], &[(-38, -24)])).contains("split or joined"));
        assert!(why(layout(&[LOCAL], &[ARRAY])).contains("no longer be used"));
        assert!(why(layout(&[ARRAY, (-10, -6)], &[ARRAY])).contains("share bytes"));
        assert!(why(layout(&[ARRAY, LOCAL], &[LOCAL])).contains("point into `v` at stack - 0xc rather than `v` at stack - 0x28"));
        // The instruction that used the array's address no longer does, and none else does.
        assert!(why(layout(&[ARRAY, LOCAL], &[])).contains("no stack object rather than `v` at stack - 0x28"));
    }

    #[test]
    fn a_wider_local_stands_for_those_it_covers() {
        let (next, wide) = ((-8, -4), (-12, -4));
        let before = layout(&[LOCAL, next], &[next]);
        assert_eq!(before.change(&layout(&[wide], &[wide]), &[wide]), None);
        assert!(before.change(&layout(&[(-12, -6), (-6, -4)], &[(-6, -4)]), &[wide]).is_some());
    }
}
