//! Binding-time grounding lattice for the concrete evaluator.
//!
//! Every concrete byte the evaluator produces carries a [`BindingTime`]:
//! whether it is knowable at load time from the image and constants
//! ([`BindingTime::Static`]), an explicit assumption the driver injected
//! ([`BindingTime::Axiom`]), or a runtime residual that must stay unknown
//! ([`BindingTime::Dynamic`]). Only `Static` bytes are admissible to an
//! authoritative image overlay; the tolerant zero-fill path is typed
//! `Dynamic` and therefore cannot reach the overlay by construction rather
//! than by review discipline.
//!
//! This is the constant-point specialization of a partial-evaluation
//! binding-time lattice (and of a three-valued abstract domain such as
//! GhidraPAL's TVL): `Static` is the singleton constant point, `Dynamic` is
//! top, and `Axiom` sits between them as a revocable, auditable assumption.

/// Binding time of one evaluated byte, ordered by uncertainty. The least
/// upper bound of two grounds is the larger ordinal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum BindingTime {
    /// Knowable at load time: file-image bytes, instruction immediates, or a
    /// deterministic operation whose operands are all `Static`. This is the
    /// only ground admitted to an authoritative image overlay.
    #[default]
    Static = 0,
    /// A concrete value the driver assumed without program evidence
    /// (synthetic stack pointer, sentinel return address). May drive
    /// evaluation and stays auditable, but never equals a program-inherent
    /// `Static` byte for overlay admission.
    Axiom = 1,
    /// A runtime-only value: an unmodeled input or a failed evaluation. The
    /// concrete byte is a residual placeholder, not evidence, and its status
    /// propagates to every dependent byte.
    Dynamic = 2,
}

impl BindingTime {
    /// Least upper bound: the weakest ground that covers both inputs.
    pub fn join(self, other: BindingTime) -> BindingTime {
        self.max(other)
    }

    pub fn is_static(self) -> bool {
        self == BindingTime::Static
    }
}

/// A concrete byte paired with its binding time.
#[derive(Clone, Copy, Debug)]
pub struct TrackedByte {
    pub value: u8,
    pub ground: BindingTime,
}

impl TrackedByte {
    pub fn new_static(value: u8) -> Self {
        TrackedByte { value, ground: BindingTime::Static }
    }

    pub fn new_axiom(value: u8) -> Self {
        TrackedByte { value, ground: BindingTime::Axiom }
    }

    pub fn new_dynamic(value: u8) -> Self {
        TrackedByte { value, ground: BindingTime::Dynamic }
    }
}

/// A RAM write whose ground is not [`BindingTime::Static`], recorded for the
/// agent-facing unknown report instead of being silently committed.
#[derive(Clone, Copy, Debug)]
pub struct UnknownSite {
    pub addr: u64,
    pub ground: BindingTime,
}

/// Join the grounds of a byte slice. An empty slice is `Static` (the lattice
/// identity), so a zero-width derivation does not weaken its consumers.
pub fn join_all(bytes: &[TrackedByte]) -> BindingTime {
    bytes
        .iter()
        .map(|b| b.ground)
        .fold(BindingTime::Static, BindingTime::join)
}

/// Binding time of a byte selected through an address — a `LOAD` result or a
/// `STORE` destination. A `Dynamic` address means the selected location itself
/// is unknown, so the byte is unknowable regardless of its content ground. An
/// `Axiom` address is the driver-allocated, fully determinate synthetic stack,
/// so it leaves the content's own ground intact instead of tainting every
/// value spilled and reloaded through it.
pub fn addressed_ground(addr: BindingTime, content: BindingTime) -> BindingTime {
    if addr == BindingTime::Dynamic {
        BindingTime::Dynamic
    } else {
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lattice_order_and_identity() {
        assert!(BindingTime::Static < BindingTime::Axiom);
        assert!(BindingTime::Axiom < BindingTime::Dynamic);
        assert_eq!(BindingTime::Static.join(BindingTime::Static), BindingTime::Static);
        assert_eq!(BindingTime::Static.join(BindingTime::Axiom), BindingTime::Axiom);
        assert_eq!(BindingTime::Axiom.join(BindingTime::Static), BindingTime::Axiom);
    }

    #[test]
    fn dynamic_is_top() {
        for g in [BindingTime::Static, BindingTime::Axiom, BindingTime::Dynamic] {
            assert_eq!(g.join(BindingTime::Dynamic), BindingTime::Dynamic);
            assert_eq!(BindingTime::Dynamic.join(g), BindingTime::Dynamic);
        }
    }

    #[test]
    fn join_is_associative_and_commutative() {
        let grounds = [BindingTime::Static, BindingTime::Axiom, BindingTime::Dynamic];
        for a in grounds {
            for b in grounds {
                for c in grounds {
                    assert_eq!(a.join(b).join(c), a.join(b.join(c)));
                    assert_eq!(a.join(b), b.join(a));
                }
            }
        }
    }

    #[test]
    fn join_all_tracks_the_weakest_byte() {
        let bytes = [
            TrackedByte::new_static(1),
            TrackedByte::new_axiom(2),
            TrackedByte::new_static(3),
        ];
        assert_eq!(join_all(&bytes), BindingTime::Axiom);
        let tainted = [
            TrackedByte::new_static(1),
            TrackedByte::new_dynamic(0),
            TrackedByte::new_axiom(2),
        ];
        assert_eq!(join_all(&tainted), BindingTime::Dynamic);
        assert_eq!(join_all(&[]), BindingTime::Static);
    }

    #[test]
    fn constructors_tag_their_ground() {
        assert_eq!(TrackedByte::new_static(7).ground, BindingTime::Static);
        assert_eq!(TrackedByte::new_axiom(7).ground, BindingTime::Axiom);
        assert_eq!(TrackedByte::new_dynamic(0).ground, BindingTime::Dynamic);
        assert!(TrackedByte::new_static(7).ground.is_static());
        assert!(!TrackedByte::new_dynamic(7).ground.is_static());
    }

    #[test]
    fn addressed_ground_only_dynamic_addresses_taint() {
        use BindingTime::*;
        // Dynamic address: the selected byte is unknowable, whatever it holds.
        for content in [Static, Axiom, Dynamic] {
            assert_eq!(addressed_ground(Dynamic, content), Dynamic);
        }
        // A concrete axiom address (synthetic stack) preserves content ground:
        // spilling a static value and reloading it must not taint the value.
        assert_eq!(addressed_ground(Axiom, Static), Static);
        assert_eq!(addressed_ground(Axiom, Axiom), Axiom);
        assert_eq!(addressed_ground(Axiom, Dynamic), Dynamic);
        // Static address is identity on the content ground.
        assert_eq!(addressed_ground(Static, Static), Static);
        assert_eq!(addressed_ground(Static, Axiom), Axiom);
        assert_eq!(addressed_ground(Static, Dynamic), Dynamic);
    }
}
