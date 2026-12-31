//! Declarative pass schedule, based on `decompiler/cpp/coreaction.cc`
//! `ActionDatabase::universalAction` and extended with kuna-specific passes.
//!
//! [`SchedNode`] records registration order, groups and flags; materialization
//! creates the engine's actions and rule pools. Each root (`decompile`,
//! `jumptable`, etc.) selects groups through [`Action::clone_filtered`].
//! Rule rows supply their registration names and groups, while action leaves
//! obtain those from their constructors.
//!
//! Listings retain the upstream `list action` format. The regression fixture
//! pins kuna's current tree, not an unchanged upstream schedule. Tests also
//! require [`UNPORTED_ALLOWLIST`] to remain empty.

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_base::types::int4;

use crate::action::{
    ruleflags, Action, ActionDatabase, ActionGroup, ActionPool, ActionRestartGroup, Rule,
    RuleState, UNIVERSAL_NAME,
};

/// Metadata for an omitted upstream pass, retained for API compatibility.
#[derive(Debug, Clone, Copy)]
pub struct UnportedEntry {
    /// The C++ `getName()` of the missing Action/Rule (the dump token).
    pub name: &'static str,
    /// The `universalAction` group argument it was registered under.
    pub group: &'static str,
    /// The dependency preventing its implementation.
    pub blocked_by: &'static str,
}

/// No upstream pass is currently allowlisted as missing. Listing tests require
/// this to stay empty and do not strip entries from the expected snapshot.
pub const UNPORTED_ALLOWLIST: &[UnportedEntry] = &[];

// =============================================================================
// SchedNode — the declarative schedule (ADR 0005)
// =============================================================================

/// A registration row for one [`Rule`] inside an [`ActionPool`]: the C++
/// `Rule::getName()`, the `universalAction` group, and a thunk constructing a
/// fresh boxed instance.
pub struct RuleRow {
    /// The Rule's name (C++ 3rd `Rule(...)` ctor arg), used for the pool dump
    /// and the [`RuleState`].
    pub name: &'static str,
    /// The `universalAction` group argument (the [`RuleState`] basegroup).
    pub group: &'static str,
    /// Construct a fresh boxed Rule.
    pub ctor: fn() -> Box<dyn Rule>,
}

/// A thunk constructing a fresh boxed leaf [`Action`].  A `Box<dyn Fn>` (not a
/// bare `fn`) so the few actions carrying architecture state (the stack
/// [`AddrSpace`] for `stackptrflow` / `extrapopsetup`) can capture it.
pub type ActionCtor = Box<dyn Fn() -> Box<dyn Action>>;

/// A node in the declarative universal schedule (ADR 0005).
pub enum SchedNode {
    /// A leaf [`Action`], constructed by its own module's ctor (which fixes its
    /// name).  The thunk yields a freshly boxed action.
    Action(ActionCtor),
    /// An [`ActionPool`]: a flagged, named bag of [`Rule`]s in registration
    /// order.
    Pool { flags: u32, name: &'static str, rules: Vec<RuleRow> },
    /// An [`ActionGroup`]: a flagged, named ordered list of children.
    Group { flags: u32, name: &'static str, children: Vec<SchedNode> },
    /// The outer [`ActionRestartGroup`]: like a group, with a restart bound.
    RestartGroup { flags: u32, name: &'static str, max: int4, children: Vec<SchedNode> },
}

impl SchedNode {
    /// Materialize this declarative node into a concrete engine [`Action`] tree
    /// (C++ the imperative `new ActionGroup(...) / addAction / addRule` calls).
    pub fn materialize(self) -> Box<dyn Action> {
        match self {
            SchedNode::Action(ctor) => ctor(),
            SchedNode::Pool { flags, name, rules } => {
                let mut pool = ActionPool::new(flags, name);
                for row in rules {
                    let rule = (row.ctor)();
                    pool.add_rule(RuleState::new(row.group, 0, row.name), rule);
                }
                Box::new(pool)
            }
            SchedNode::Group { flags, name, children } => {
                let mut grp = ActionGroup::new(flags, name);
                for child in children {
                    grp.add_action(child.materialize());
                }
                Box::new(grp)
            }
            SchedNode::RestartGroup { flags, name, max, children } => {
                let mut grp = ActionRestartGroup::new(flags, name, max);
                for child in children {
                    grp.add_action(child.materialize());
                }
                Box::new(grp)
            }
        }
    }

    /// Whether this node survives a `clone(grouplist)` filter — used to decide
    /// if a parent's loop must print it (and add a trailing `endl`).  Mirrors
    /// [`Action::clone_filtered`]: a leaf Action survives iff its group is
    /// enabled; a [`SchedNode::Pool`] iff ≥1 rule survives (by group); a
    /// group/restart-group iff ≥1 child survives.
    fn survives(&self, grouplist: &ActionListFilter) -> bool {
        match self {
            SchedNode::Action(ctor) => grouplist.contains(ctor().get_group()),
            SchedNode::Pool { rules, .. } => {
                rules.iter().any(|r| grouplist.contains(r.group))
            }
            SchedNode::Group { children, .. } | SchedNode::RestartGroup { children, .. } => {
                children.iter().any(|c| c.survives(grouplist))
            }
        }
    }

    /// Render this node, filtered by `grouplist`, exactly as the C++
    /// `Action::print` / `ActionGroup::print` / `ActionPool::print` virtuals do
    /// (`action.cc:132/428/753`).  Appends to `out`, returns the next index.
    ///
    /// Newline discipline matches C++: a leaf `Action::print` writes **no**
    /// trailing newline (the parent's loop adds one after each child); a
    /// group/pool writes its own header `endl` and a trailing `endl` after each
    /// of its children, so a nested group/pool ends with a `\n` and the parent
    /// then adds *another* — the blank-line-after-container the C++ produces.
    /// Caller must only invoke this when [`survives`](Self::survives) is true.
    fn print_listing(&self, out: &mut String, num: int4, depth: int4, grouplist: &ActionListFilter) -> int4 {
        match self {
            SchedNode::Action(ctor) => {
                // Leaf: one line, no trailing newline (C++ Action::print).
                let act = ctor();
                let base = act.base();
                print_action_line(out, num, base.flags, base.breakpoint, depth, act.get_name())
            }
            SchedNode::Pool { flags, name, rules } => {
                // C++ ActionPool::print: header + endl, then each surviving rule
                // line + endl.
                let mut num = print_action_line(out, num, *flags, 0, depth, name);
                out.push('\n');
                let rdepth = depth + 1;
                for r in rules.iter().filter(|r| grouplist.contains(r.group)) {
                    print_rule_line(out, num, false, false, rdepth, r.name);
                    out.push('\n');
                    num += 1;
                }
                num
            }
            SchedNode::Group { flags, name, children } => {
                Self::print_container(out, num, *flags, name, depth, children, grouplist)
            }
            SchedNode::RestartGroup { flags, name, children, .. } => {
                Self::print_container(out, num, *flags, name, depth, children, grouplist)
            }
        }
    }

    /// C++ `ActionGroup::print` body: header + endl, then for each *surviving*
    /// child `{ child.print(...); endl; }`.  The trailing endl after every child
    /// is what gives nested groups/pools a blank line beneath them.
    fn print_container(
        out: &mut String,
        num: int4,
        flags: u32,
        name: &str,
        depth: int4,
        children: &[SchedNode],
        grouplist: &ActionListFilter,
    ) -> int4 {
        let mut num = print_action_line(out, num, flags, 0, depth, name);
        out.push('\n');
        for child in children {
            if !child.survives(grouplist) {
                continue; // clone(grouplist) dropped it; no line, no endl
            }
            num = child.print_listing(out, num, depth + 1, grouplist);
            out.push('\n'); // C++ `s << endl;` after every child
        }
        num
    }

    /// Produce the full `list action`-style dump of this (universal) tree as the
    /// **`grp` root** would derive it — the byte-for-byte equivalent of
    /// `getCurrent()->print(s,0,0)` after `setCurrent(grp)`.  The root is the
    /// universal restart group, which always survives, so no outer trailing
    /// newline is added (the C++ top-level call adds none either).
    pub fn list_action_dump(&self, grouplist: &ActionListFilter) -> String {
        let mut out = String::new();
        if self.survives(grouplist) {
            self.print_listing(&mut out, 0, 0, grouplist);
        }
        out
    }
}

/// The set of enabled groups used to filter a [`SchedNode`] listing — a thin
/// wrapper matching [`crate::action::ActionGroupList::contains`] semantics.
pub struct ActionListFilter {
    groups: std::collections::BTreeSet<String>,
}

impl ActionListFilter {
    /// Build from group member names.
    pub fn from_names<I, S>(names: I) -> ActionListFilter
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        ActionListFilter { groups: names.into_iter().map(Into::into).collect() }
    }

    /// Whether the group is enabled.
    pub fn contains(&self, g: &str) -> bool {
        self.groups.contains(g)
    }
}

/// Emit one `Action::print` line (`action.cc:132`): `setw(4)` index, the 8-char
/// `" repeat "`/blank, the `!`/`S`/`A` flag columns, `depth*5+2` indent, name.
/// Returns `num+1`.
///
/// Zero-padding matches the original C++ console capture's sticky
/// `setfill('0')` and is retained in the kuna listing snapshot.
fn print_action_line(
    out: &mut String,
    num: int4,
    flags: u32,
    breakpoint: u32,
    depth: int4,
    name: &str,
) -> int4 {
    use std::fmt::Write;
    let _ = write!(out, "{num:04}");
    out.push_str(if (flags & ruleflags::rule_repeatapply) != 0 { " repeat " } else { "        " });
    out.push(if (flags & ruleflags::rule_onceperfunc) != 0 { '!' } else { ' ' });
    out.push(if (breakpoint & (1 | 2)) != 0 { 'S' } else { ' ' }); // break_start|tmpbreak_start
    out.push(if (breakpoint & (4 | 8)) != 0 { 'A' } else { ' ' }); // break_action|tmpbreak_action
    for _ in 0..(depth * 5 + 2) {
        out.push(' ');
    }
    out.push_str(name);
    num + 1
}

/// Emit one `ActionPool::print` rule line (`action.cc:765`): `setw(4)` index,
/// the `D`/`A` columns, `depth*5+2` indent, rule name.  (No newline.)
///
/// Zero-padded index, for the same sticky-`setfill('0')` reason as
/// [`print_action_line`].
fn print_rule_line(out: &mut String, num: int4, disabled: bool, break_action: bool, depth: int4, name: &str) {
    use std::fmt::Write;
    let _ = write!(out, "{num:04}");
    out.push(if disabled { 'D' } else { ' ' });
    out.push(if break_action { 'A' } else { ' ' });
    for _ in 0..(depth * 5 + 2) {
        out.push(' ');
    }
    out.push_str(name);
}

// Declarative-DSL helpers (kept terse so the spec body reads like the C++).
macro_rules! act {
    ($e:expr) => {
        SchedNode::Action(Box::new(|| $e))
    };
}
macro_rules! rrow {
    ($name:expr, $group:expr, $ctor:expr) => {
        RuleRow { name: $name, group: $group, ctor: || Box::new($ctor) }
    };
}

const REPEAT: u32 = ruleflags::rule_repeatapply;
const ONCE: u32 = ruleflags::rule_onceperfunc;

// =============================================================================
// The universal schedule (based on coreaction.cc:5734-6031)
// =============================================================================

/// Build the universal [`SchedNode`] tree, including kuna-specific passes.
///
/// `stackspace` / `stackspace_index` correspond to the C++
/// `conf->getStackSpace()` (the same `AddrSpace`, passed both as the `Rc`
/// handle [`ActionStackPtrFlow`](crate::coreaction_render::ActionStackPtrFlow)
/// keeps and as the manager *index*
/// [`ActionExtraPopSetup`](crate::coreaction_protos::ActionExtraPopSetup) keeps).
/// `extra_pool_rules` are the architecture's
/// CPU-specific `conf->extra_pool_rules`, appended to `oppool1` exactly as the
/// C++ loop does. `truncated` is whether the default data space is truncated
/// (the C++ `RulePtrFlow` constructor's `hasTruncations`). The stack-space
/// arguments do not affect listing fields; extra rules do. The default-tree
/// snapshot uses `None`/`vec![]`/`false`.
pub fn universal_sched(
    stackspace: Option<Rc<AddrSpace>>,
    stackspace_index: Option<i32>,
    extra_pool_rules: Vec<RuleRow>,
    truncated: bool,
) -> SchedNode {
    universal_sched_with(
        stackspace,
        stackspace_index,
        extra_pool_rules,
        truncated,
        crate::kuna_loweredswitch::new_shared_store(),
    )
}

/// [`universal_sched`] with the lowered-switch table its Detect and Install
/// halves share given, so the [`ActionDatabase`] that installs the tree can hold
/// it too.
pub fn universal_sched_with(
    stackspace: Option<Rc<AddrSpace>>,
    stackspace_index: Option<i32>,
    extra_pool_rules: Vec<RuleRow>,
    truncated: bool,
    lowered_store: crate::kuna_loweredswitch::SharedLoweredSwitchStore,
) -> SchedNode {
    use crate::blockaction::{
        ActionBlockStructure, ActionBranchFlip, ActionFinalStructure, ActionNodeJoin,
        ActionNormalizeBranches, ActionPreferComplement, ActionReturnSplit, ActionStructureTransform,
    };
    use crate::coreaction_cleanup::{
        ActionAssignHigh, ActionCopyMarker, ActionDominantCopy, ActionHideShadow, ActionMarkExplicit,
        ActionMarkImplied, ActionMarkIndirectOnly, ActionMergeAdjacent, ActionMergeCopy,
        ActionMergeMultiEntry, ActionMergeRequired, ActionMergeType, ActionNameVars, ActionSetCasts,
    };
    use crate::coreaction_early::{
        ActionConstbase, ActionDeterminedBranch, ActionDoNothing, ActionHeritage,
        ActionLateDoNothing, ActionNonzeroMask, ActionNormalizeSetup, ActionRedundBranch,
        ActionSpacebase, ActionStart, ActionStartCleanUp, ActionStartTypes, ActionStop,
        ActionUnreachable, ActionVarnodeProps,
    };
    use crate::coreaction_protos::{
        ActionActiveParam, ActionActiveReturn, ActionDefaultParams, ActionExtraPopSetup,
        ActionFuncLink, ActionFuncLinkOutOnly, ActionInputPrototype, ActionOutputPrototype,
        ActionParamDouble, ActionPrototypeTypes, ActionPrototypeWarnings, ActionRestrictLocal,
        ActionReturnRecovery,
    };
    use crate::coreaction_render::{
        ActionConditionalConst, ActionConstantPtr, ActionDeadCode, ActionDeindirect,
        ActionDirectWrite, ActionDynamicMapping, ActionDynamicSymbols, ActionForceGoto,
        ActionInferTypes, ActionInternalStorage, ActionLaneDivide, ActionLikelyTrash,
        ActionMapGlobals, ActionMappedLocalSync, ActionMultiCse, ActionRestructureVarnode,
        ActionSegmentize, ActionShadowVar, ActionStackPtrFlow, ActionSwitchNorm,
        ActionUnjustifiedParams,
    };

    // --- oppool1 (the in-mainloop rule bag) -------------------------------
    let mut oppool1_rules: Vec<RuleRow> = vec![
        rrow!("earlyremoval", "deadcode", crate::ruleaction_1::RuleEarlyRemoval::new("deadcode")),
        rrow!("termorder", "analysis", crate::ruleaction_1::RuleTermOrder::new("analysis")),
        rrow!("selectcse", "analysis", crate::ruleaction_1::RuleSelectCse::new("analysis")),
        rrow!("collect_terms", "analysis", crate::ruleaction_1::RuleCollectTerms::new("analysis")),
        rrow!("pullsub_multi", "analysis", crate::ruleaction_1::RulePullsubMulti::new("analysis")),
        rrow!("pullsub_indirect", "analysis", crate::ruleaction_1::RulePullsubIndirect::new("analysis")),
        rrow!("push_multi", "nodejoin", crate::ruleaction_1::RulePushMulti::new("nodejoin")),
        rrow!("sborrow", "analysis", crate::ruleaction_3::RuleSborrow),
        rrow!("scarry", "analysis", crate::ruleaction_3::RuleScarry),
        rrow!("intlessequal", "canonicalcompare", crate::ruleaction_1::RuleIntLessEqual::new("canonicalcompare")),
        rrow!("trivialarith", "analysis", crate::ruleaction_2::RuleTrivialArith),
        rrow!("trivialbool", "analysis", crate::ruleaction_2::RuleTrivialBool),
        rrow!("trivialshift", "analysis", crate::ruleaction_3::RuleTrivialShift),
        rrow!("signshift", "analysis", crate::ruleaction_3::RuleSignShift),
        rrow!("testsign", "analysis", crate::ruleaction_3::RuleTestSign),
        rrow!("identityel", "analysis", crate::ruleaction_3::RuleIdentityEl),
        rrow!("ormask", "analysis", crate::ruleaction_1::RuleOrMask::new("analysis")),
        rrow!("andmask", "analysis", crate::ruleaction_1::RuleAndMask::new("analysis")),
        rrow!("orconsume", "analysis", crate::ruleaction_1::RuleOrConsume::new("analysis")),
        rrow!("orcollapse", "analysis", crate::ruleaction_1::RuleOrCollapse::new("analysis")),
        rrow!("andorlump", "analysis", crate::ruleaction_1::RuleAndOrLump::new("analysis")),
        rrow!("shiftbitops", "analysis", crate::ruleaction_1::RuleShiftBitops::new("analysis")),
        rrow!("rightshiftand", "analysis", crate::ruleaction_1::RuleRightShiftAnd::new("analysis")),
        rrow!("notdistribute", "analysis", crate::ruleaction_1::RuleNotDistribute::new("analysis")),
        rrow!("highorderand", "analysis", crate::ruleaction_1::RuleHighOrderAnd::new("analysis")),
        rrow!("anddistribute", "analysis", crate::ruleaction_1::RuleAndDistribute::new("analysis")),
        rrow!("andcommute", "analysis", crate::ruleaction_2::RuleAndCommute),
        rrow!("andpiece", "analysis", crate::ruleaction_2::RuleAndPiece),
        rrow!("andzext", "analysis", crate::ruleaction_2::RuleAndZext),
        rrow!("andcompare", "analysis", crate::ruleaction_2::RuleAndCompare),
        rrow!("doublesub", "analysis", crate::ruleaction_2::RuleDoubleSub),
        rrow!("wideslice", "analysis", crate::kuna_wideslice::RuleWideSlice::new("analysis")),
        rrow!("doubleshift", "analysis", crate::ruleaction_2::RuleDoubleShift),
        rrow!("doublearithshift", "analysis", crate::ruleaction_2::RuleDoubleArithShift),
        rrow!("concatshift", "analysis", crate::ruleaction_2::RuleConcatShift),
        rrow!("leftright", "analysis", crate::ruleaction_2::RuleLeftRight),
        rrow!("boolsignshift", "analysis", crate::kuna_booleanmask::RuleBoolSignShift::with_group("analysis")),
        rrow!("simdshufflelane", "analysis", crate::kuna_simdlane::RuleSimdShuffleLane::with_group("analysis")),
        rrow!("constspaceload", "analysis", crate::kuna_constspaceload::RuleConstSpaceLoad::with_group("analysis")),
        rrow!("x87truncate", "analysis", crate::kuna_x87truncate::RuleX87Truncate::new("analysis")),
        rrow!("hexfloat", "analysis", crate::kuna_hexfloat::RuleHexFloat::new("analysis")),
        rrow!("gobool", "analysis", crate::kuna_gobool::RuleGoBoolReturn::with_group(false, "analysis")),
        rrow!("boolsignless", "analysis", crate::kuna_flagcompare::RuleBoolSignLess::with_group("analysis")),
        rrow!("sborrowge", "analysis", crate::kuna_flagcompare::RuleSborrowGe::with_group("analysis")),
        rrow!("shiftcompare", "analysis", crate::ruleaction_2::RuleShiftCompare),
        rrow!("shift2mult", "analysis", crate::ruleaction_3::RuleShift2Mult),
        rrow!("shiftpiece", "analysis", crate::ruleaction_3::RuleShiftPiece),
        rrow!("addcarrychain", "analysis", crate::kuna_addcarrychain::RuleAddCarryChain::with_group("analysis")),
        rrow!("multicollapse", "analysis", crate::ruleaction_3::RuleMultiCollapse::default()),
        rrow!("indirectcollapse", "analysis", crate::ruleaction_3::RuleIndirectCollapse),
        rrow!("2comp2mult", "analysis", crate::ruleaction_3::Rule2Comp2Mult),
        rrow!("sub2add", "analysis", crate::ruleaction_3::RuleSub2Add),
        rrow!("carryelim", "analysis", crate::ruleaction_3::RuleCarryElim),
        rrow!("bxor2notequal", "analysis", crate::ruleaction_1::RuleBxor2NotEqual::new("analysis")),
        rrow!("less2zero", "analysis", crate::ruleaction_5::RuleLess2Zero::new("analysis")),
        rrow!("lessequal2zero", "analysis", crate::ruleaction_5::RuleLessEqual2Zero::new("analysis")),
        rrow!("sless2zero", "analysis", crate::ruleaction_5::RuleSLess2Zero::new("analysis")),
        rrow!("equal2zero", "analysis", crate::ruleaction_5::RuleEqual2Zero::new("analysis")),
        rrow!("equal2constant", "analysis", crate::ruleaction_5::RuleEqual2Constant::new("analysis")),
        rrow!("threewaycomp", "analysis", crate::ruleaction_8::RuleThreeWayCompare),
        rrow!("xorcollapse", "analysis", crate::ruleaction_3::RuleXorCollapse),
        rrow!("addmultcollapse", "analysis", crate::ruleaction_3::RuleAddMultCollapse),
        rrow!("arraystride", "analysis", crate::kuna_arraystride::RuleArrayStride::with_group(false, "analysis")),
        rrow!("collapseconstants", "analysis", crate::ruleaction_3::RuleCollapseConstants),
        rrow!("transformcpool", "analysis", crate::ruleaction_3::RuleTransformCpool),
        rrow!("propagatecopy", "analysis", crate::ruleaction_3::RulePropagateCopy),
        rrow!("zexteliminate", "analysis", crate::ruleaction_2::RuleZextEliminate),
        rrow!("slesstoless", "analysis", crate::ruleaction_2::RuleSlessToLess),
        rrow!("zextsless", "analysis", crate::ruleaction_2::RuleZextSless),
        rrow!("bitundistribute", "analysis", crate::ruleaction_2::RuleBitUndistribute),
        rrow!("booleanundistribute", "analysis", crate::ruleaction_2::RuleBooleanUndistribute),
        rrow!("booleandedup", "analysis", crate::ruleaction_3::RuleBooleanDedup),
        rrow!("boolzext", "analysis", crate::ruleaction_3::RuleBoolZext),
        rrow!("booleannegate", "analysis", crate::ruleaction_3::RuleBooleanNegate),
        rrow!("logic2bool", "analysis", crate::ruleaction_3::RuleLogic2Bool),
        rrow!("subextcomm", "analysis", crate::ruleaction_4::RuleSubExtComm),
        rrow!("subcommute", "analysis", crate::ruleaction_4::RuleSubCommute),
        rrow!("concatcommute", "analysis", crate::ruleaction_4::RuleConcatCommute),
        rrow!("concatzext", "analysis", crate::ruleaction_4::RuleConcatZext),
        rrow!("zextcommute", "analysis", crate::ruleaction_4::RuleZextCommute),
        rrow!("zextshiftzext", "analysis", crate::ruleaction_4::RuleZextShiftZext),
        rrow!("shiftand", "analysis", crate::ruleaction_4::RuleShiftAnd),
        rrow!("concatzero", "analysis", crate::ruleaction_4::RuleConcatZero),
        rrow!("concatleftshift", "analysis", crate::ruleaction_4::RuleConcatLeftShift),
        rrow!("subzext", "analysis", crate::ruleaction_4::RuleSubZext),
        rrow!("subcancel", "analysis", crate::ruleaction_4::RuleSubCancel),
        rrow!("shiftsub", "analysis", crate::ruleaction_4::RuleShiftSub),
        rrow!("humptydumpty", "analysis", crate::ruleaction_4::RuleHumptyDumpty),
        rrow!("dumptyhump", "analysis", crate::ruleaction_4::RuleDumptyHump),
        rrow!("humptyor", "analysis", crate::ruleaction_4::RuleHumptyOr),
        rrow!("negateidentity", "analysis", crate::ruleaction_1::RuleNegateIdentity::new("analysis")),
        rrow!("subnormal", "analysis", crate::ruleaction_6::RuleSubNormal::new("analysis")),
        rrow!("positivediv", "analysis", crate::ruleaction_6::RulePositiveDiv::new("analysis")),
        rrow!("divtermadd", "analysis", crate::ruleaction_6::RuleDivTermAdd::new("analysis")),
        rrow!("divtermadd2", "analysis", crate::ruleaction_6::RuleDivTermAdd2::new("analysis")),
        rrow!("divopt", "analysis", crate::ruleaction_6::RuleDivOpt::new("analysis")),
        rrow!("signform", "analysis", crate::ruleaction_7::RuleSignForm),
        rrow!("signform2", "analysis", crate::ruleaction_7::RuleSignForm2),
        rrow!("signdiv2", "analysis", crate::ruleaction_7::RuleSignDiv2),
        rrow!("divchain", "analysis", crate::ruleaction_7::RuleDivChain),
        rrow!("signnearmult", "analysis", crate::ruleaction_7::RuleSignNearMult),
        rrow!("modopt", "analysis", crate::ruleaction_7::RuleModOpt),
        // (kuna) after modopt, so a constant remainder is recognized first.
        rrow!("divnarrow", "analysis", crate::kuna_divnarrow::RuleDivNarrow::new("analysis")),
        rrow!("signmod2nopt", "analysis", crate::ruleaction_7::RuleSignMod2nOpt),
        rrow!("signmod2nopt2", "analysis", crate::ruleaction_7::RuleSignMod2nOpt2),
        rrow!("signmod2opt", "analysis", crate::ruleaction_7::RuleSignMod2Opt),
        rrow!("switchsingle", "analysis", crate::ruleaction_4::RuleSwitchSingle),
        rrow!("condnegate", "analysis", crate::ruleaction_4::RuleCondNegate),
        rrow!("boolnegate", "analysis", crate::ruleaction_5::RuleBoolNegate::new("analysis")),
        rrow!("lessequal", "analysis", crate::ruleaction_2::RuleLessEqual),
        rrow!("lessnotequal", "analysis", crate::ruleaction_2::RuleLessNotEqual),
        rrow!("lessone", "analysis", crate::ruleaction_1::RuleLessOne::new("analysis")),
        rrow!("rangemeld", "analysis", crate::ruleaction_1::RuleRangeMeld::new("analysis")),
        rrow!("ovlesssimplify", "analysis", crate::kuna_ovlesssimplify::RuleOvLessSimplify::with_group("analysis")),
        rrow!("opaquepredicate", "analysis", crate::kuna_opaquepredicate::RuleOpaquePredicate::new("analysis")),
        rrow!("floatrange", "analysis", crate::ruleaction_2::RuleFloatRange),
        rrow!("piece2zext", "analysis", crate::ruleaction_1::RulePiece2Zext::new("analysis")),
        rrow!("piece2sext", "analysis", crate::ruleaction_1::RulePiece2Sext::new("analysis")),
        rrow!("popcountboolxor", "analysis", crate::ruleaction_8::RulePopcountBoolXor),
        rrow!("xorswap", "analysis", crate::ruleaction_8::RuleXorSwap),
        rrow!("lzcountshiftbool", "analysis", crate::ruleaction_8::RuleLzcountShiftBool),
        rrow!("floatsign", "analysis", crate::ruleaction_8::RuleFloatSign),
        rrow!("orcompare", "analysis", crate::ruleaction_8::RuleOrCompare),
        rrow!("subvar_and", "subvar", crate::subflow::RuleSubvarAnd::new("subvar")),
        rrow!("subvar_subpiece", "subvar", crate::subflow::RuleSubvarSubpiece::new("subvar")),
        rrow!("splitflow", "subvar", crate::subflow::RuleSplitFlow::new("subvar")),
        if truncated {
            rrow!("ptrflow", "subvar", crate::ruleaction_7::RulePtrFlow::new(true))
        } else {
            rrow!("ptrflow", "subvar", crate::ruleaction_7::RulePtrFlow::new(false))
        },
        rrow!("subvar_compzero", "subvar", crate::subflow::RuleSubvarCompZero::new("subvar")),
        rrow!("subvar_shift", "subvar", crate::subflow::RuleSubvarShift::new("subvar")),
        rrow!("subvar_zext", "subvar", crate::subflow::RuleSubvarZext::new("subvar")),
        rrow!("subvar_sext", "subvar", crate::subflow::RuleSubvarSext::new("subvar")),
        rrow!("wordreturn", "subvar", crate::kuna_wordreturn::RuleWordReturn::new("subvar")),
        rrow!("negatenegate", "analysis", crate::ruleaction_7::RuleNegateNegate),
        rrow!("conditionalmove", "conditionalexe", crate::ruleaction_7::RuleConditionalMove::new()),
        rrow!("orpredicate", "conditionalexe", crate::condexe::RuleOrPredicate::new("conditionalexe")),
        rrow!("funcptrencoding", "analysis", crate::ruleaction_8::RuleFuncPtrEncoding),
        rrow!("subfloat_convert", "floatprecision", crate::subflow::RuleSubfloatConvert::new("floatprecision")),
        rrow!("floatcast", "floatprecision", crate::ruleaction_7::RuleFloatCast),
        rrow!("ignorenan", "floatprecision", crate::ruleaction_7::RuleIgnoreNan),
        rrow!("unsigned2float", "analysis", crate::ruleaction_8::RuleUnsigned2Float),
        rrow!("int2floatcollapse", "analysis", crate::ruleaction_8::RuleInt2FloatCollapse),
        rrow!("ptraddundo", "typerecovery", crate::ruleaction_6::RulePtraddUndo::new("typerecovery")),
        rrow!("ptrsubundo", "typerecovery", crate::ruleaction_6::RulePtrsubUndo::new("typerecovery")),
        rrow!("segment", "segment", crate::ruleaction_7::RuleSegment),
        rrow!("piecepathology", "protorecovery", crate::ruleaction_8::RulePiecePathology),
        rrow!("doubleload", "doubleload", crate::double::RuleDoubleLoad::new("doubleload")),
        rrow!("doublestore", "doubleprecis", crate::double::RuleDoubleStore::new("doubleprecis")),
        rrow!("doublein", "doubleprecis", crate::double::RuleDoubleIn::new("doubleprecis")),
        rrow!("doubleout", "doubleprecis", crate::double::RuleDoubleOut::new("doubleprecis")),
        rrow!("stackprobeloop", "analysis", crate::kuna_stackprobeloop::RuleStackProbeLoop::new("analysis")),
        // (kuna deobf) residue rules, inert unless the body's policy asks for them.
        rrow!("residuelogic", "analysis", crate::kuna_residuerules::RuleResidueLogic::new("analysis")),
        rrow!("residuearith", "analysis", crate::kuna_residuerules::RuleResidueArith::new("analysis")),
        rrow!("residuepiece", "analysis", crate::kuna_residuerules::RuleResiduePiece::new("analysis")),
        rrow!("residuecarry", "analysis", crate::kuna_residuerules::RuleResidueCarry::new("analysis")),
        rrow!("mba", "analysis", crate::kuna_mba::RuleMba::new("analysis")),
        rrow!("entryacrosscall", "analysis", crate::kuna_entryregister::RuleEntryAcrossCall::new("analysis")),
    ];
    oppool1_rules.extend(extra_pool_rules);

    // --- oppool2 (post-blockstructure, type-pointer rules) ----------------
    let oppool2_rules: Vec<RuleRow> = vec![
        rrow!("pushptr", "typerecovery", crate::ruleaction_5::RulePushPtr::new("typerecovery")),
        rrow!("structoffset0", "typerecovery", crate::ruleaction_5::RuleStructOffset0::new("typerecovery")),
        rrow!("ptrarith", "typerecovery", crate::ruleaction_5::RulePtrArith::new("typerecovery")),
        // (kuna/upstream) RuleIndirectConcat("analysis") is commented out upstream.
        rrow!("loadvarnode", "stackvars", crate::ruleaction_4::RuleLoadVarnode),
        rrow!("storevarnode", "stackvars", crate::ruleaction_4::RuleStoreVarnode),
        // (kuna) callpush: after storevarnode, so a push in a tracked frame is
        // that rule's stack COPY first.
        rrow!("callpush", "stackvars", crate::kuna_callpush::RuleCallPush::with_group("stackvars")),
    ];

    // --- cleanup pool -----------------------------------------------------
    let cleanup_rules: Vec<RuleRow> = vec![
        rrow!("multnegone", "cleanup", crate::ruleaction_6::RuleMultNegOne::new("cleanup")),
        rrow!("addunsigned", "cleanup", crate::ruleaction_6::RuleAddUnsigned::new("cleanup")),
        rrow!("2comp2sub", "cleanup", crate::ruleaction_6::Rule2Comp2Sub::new("cleanup")),
        rrow!("dumptyhumplate", "cleanup", crate::subflow::RuleDumptyHumpLate::new("cleanup")),
        rrow!("subright", "cleanup", crate::ruleaction_6::RuleSubRight::new("cleanup")),
        rrow!("floatsigncleanup", "cleanup", crate::ruleaction_8::RuleFloatSignCleanup),
        rrow!("expandload", "cleanup", crate::ruleaction_8::RuleExpandLoad),
        rrow!("ptrsubcharconstant", "cleanup", crate::ruleaction_6::RulePtrsubCharConstant::new("cleanup")),
        rrow!("extensionpush", "cleanup", crate::ruleaction_6::RuleExtensionPush::new("cleanup")),
        rrow!("piecestructure", "cleanup", crate::ruleaction_6::RulePieceStructure::new("cleanup")),
        rrow!("splitcopy", "splitcopy", crate::subflow::RuleSplitCopy::new("splitcopy")),
        rrow!("splitload", "splitpointer", crate::subflow::RuleSplitLoad::new("splitpointer")),
        rrow!("splitstore", "splitpointer", crate::subflow::RuleSplitStore::new("splitpointer")),
        rrow!("stringcopy", "constsequence", crate::constseq::RuleStringCopy::new("constsequence")),
        rrow!("stringstore", "constsequence", crate::constseq::RuleStringStore::new("constsequence")),
        rrow!("memsetcopy", "constsequence", crate::kuna_memsetsequence::RuleMemsetCopy::with_group(false, "constsequence")),
        rrow!("rodatastringcopy", "constsequence", crate::kuna_rodatastring::RuleRodataStringCopy::with_group(false, "constsequence")),
        rrow!("heaprodatastring", "constsequence", crate::kuna_heaprodatastring::RuleHeapRodataString::new(false)),
        rrow!("fatstr", "constsequence", crate::kuna_fatstr::RuleFatStr::with_group(false, "constsequence")),
        rrow!("bitfield_store", "bitfields", crate::bitfield::RuleBitFieldStore),
        rrow!("bitfield_out", "bitfields", crate::bitfield::RuleBitFieldOut),
        rrow!("bitfield_load", "bitfields", crate::bitfield::RuleBitFieldLoad),
        rrow!("bitfield_in", "bitfields", crate::bitfield::RuleBitFieldIn),
        rrow!("pull_absorb", "bitfields", crate::bitfield::RulePullAbsorb),
        rrow!("insert_absorb", "bitfields", crate::bitfield::RuleInsertAbsorb),
    ];

    // (kuna) One shared lowered-switch hint store (the C++ file-static
    // `loweredStore`): the Detect half (fullloop) writes it, the Install half
    // (mainloop) reads it on the restart.  Cloned into both action closures so
    // they reference the same inner table.
    let lowered_store_install = lowered_store.clone();
    let lowered_store_keep = lowered_store.clone();
    let lowered_store_detect = lowered_store;

    // --- stackstall (inside mainloop) -------------------------------------
    let ss_for_pf = stackspace;
    let stackstall = SchedNode::Group {
        flags: REPEAT,
        name: "stackstall",
        children: vec![
            SchedNode::Pool { flags: REPEAT, name: "oppool1", rules: oppool1_rules },
            act!(ActionLaneDivide::boxed("base")),
            act!(ActionMultiCse::boxed("analysis")),
            act!(ActionShadowVar::boxed("analysis")),
            act!(ActionDeindirect::boxed("deindirect")),
            SchedNode::Action(Box::new(move || {
                ActionStackPtrFlow::boxed("stackptrflow", ss_for_pf.clone())
            })),
        ],
    };

    // --- mainloop ---------------------------------------------------------
    let mainloop = SchedNode::Group {
        flags: REPEAT,
        name: "mainloop",
        children: vec![
            act!(ActionUnreachable::boxed("base")),
            act!(crate::p3_dataflow::kuna_stackbytecopy::ActionStackByteCopy::boxed()),
            // (kuna) cleanupcode (option `cleanupcode`, default-ON, DIV-81): delete
            // the Rust drop/deallocate call sites (SEFCOM Oxidizer's
            // CleanupCodeRemover, whose STAGE is BEFORE_VARIABLE_RECOVERY).  Runs at
            // the very top of mainloop, self-gated on `get_heritage_pass() == 0`:
            // the pre-SSA window has no INDIRECT call effects to unpick and no
            // MULTIEQUAL to patch, and deleting the CALL there is what lets the
            // ordinary ActionDeadCode fixpoint collect the argument setup that only
            // fed the drop.  Before `outline`, so a region whose only call was drop
            // glue becomes outline-eligible.  Inert on a non-Rust binary.
            act!(crate::p2_lift::kuna_cleanupcode::ActionRemoveCleanupCode::boxed("deadcode")),
            act!(crate::kuna_gojumpchain::ActionGoJumpChain::boxed("deadcode")),
            act!(crate::p2_lift::kuna_gomorestack::ActionGoMorestack::boxed("deadcode")),
            act!(crate::p2_lift::kuna_gowritebarrier::ActionGoWriteBarrier::boxed("deadcode")),
            act!(crate::p2_lift::kuna_ptrauthtrap::ActionPtrAuthTrap::boxed("deadcode")),
            // (kuna) outline (option `outline`, default-OFF - destructive, and inert
            // with no region supplied).  Excise a SUPPLIED single-entry region and
            // emit a call to a synthesized pseudofunction in its place.
            //
            // Placed BEFORE varnodeprops rather than directly before heritage: it
            // only has to be inside the pre-SSA window (it self-gates on
            // `get_heritage_pass() == 0`), and the
            // varnodeprops -> lowerswitchinstall -> heritage run below is a ported
            // C++ adjacency (coreaction.cc:5751-5756) pinned by
            // verify_w8x_allowlist.rs.  A kuna-only pass does not get to split it.
            act!(crate::p8_structure::kuna_outline::ActionOutline::boxed("blockrecovery")),
            act!(ActionVarnodeProps::boxed("base")),
            // (kuna) Install a previously-detected lowered switch BEFORE heritage
            // (coreaction.cc:5755).  `enabled` resolves the C++
            // `glb->recover_lowered_switch` gate (default-on, DIV-3); the gate does
            // not affect the dump.
            SchedNode::Action(Box::new(move || {
                Box::new(crate::kuna_loweredswitch::ActionLowerSwitchInstall::with_store(
                    false,
                    "switchnorm",
                    lowered_store_install.clone(),
                ))
            })),
            act!(ActionHeritage::boxed("base")),
            act!(ActionParamDouble::boxed("protorecovery")),
            act!(ActionSegmentize::boxed("base")),
            act!(ActionInternalStorage::boxed("base")),
            act!(ActionForceGoto::boxed("blockrecovery")),
            act!(ActionDirectWrite::boxed("protorecovery_a", true)),
            act!(ActionDirectWrite::boxed("protorecovery_b", false)),
            act!(ActionActiveParam::boxed("protorecovery")),
            act!(crate::p3_dataflow::kuna_stackalloc::ActionStackAlloc::boxed()),
            act!(ActionReturnRecovery::boxed("protorecovery")),
            act!(ActionRestrictLocal::boxed("localrecovery")),
            act!(ActionDeadCode::boxed("deadcode")),
            act!(ActionDynamicMapping::boxed("dynamic")),
            act!(ActionSpacebase::boxed("base")),
            act!(ActionNonzeroMask::boxed("analysis")),
            // (kuna) sitetypelock: pin client-asserted per-call-site output
            // types onto the call output Varnodes before the first
            // `buildLocaltypes`, so the lattice seeds from them and neither
            // propagation nor structsynth can replace them.
            act!(crate::kuna_sitetypelock::ActionSiteTypeLock::boxed("typerecovery")),
            act!(ActionInferTypes::boxed("typerecovery")),
            // (kuna) structsynth: once propagation has settled, complete a
            // `struct_N` over a pointer parameter dereferenced at two or more
            // constant offsets and type-lock the parameter to it.  It sits here
            // so the pointer-arithmetic pools below (`oppool1`'s ptr*undo,
            // `oppool2`'s ptrarith/structoffset0) rewrite the accesses into field
            // references on this same iteration.  Default OFF.
            act!(crate::kuna_structsynth::ActionStructSynth::boxed("typerecovery")),
            act!(ActionRestructureVarnode::boxed("localrecovery")),
            stackstall,
            act!(crate::p6_variables::kuna_savedregisterspills::ActionRestrictLocalSavedLanes::boxed()),
            act!(ActionRedundBranch::boxed("deadcontrolflow")),
            act!(ActionBlockStructure::boxed("blockrecovery")),
            act!(ActionConstantPtr::boxed("typerecovery")),
            SchedNode::Pool { flags: REPEAT, name: "oppool2", rules: oppool2_rules },
            act!(ActionDeterminedBranch::boxed("unreachable")),
            act!(ActionUnreachable::boxed("unreachable")),
            act!(ActionNodeJoin::boxed("nodejoin")),
            act!(crate::p8_structure::kuna_latchjoin::ActionLatchJoin::boxed("nodejoin")),
            act!(crate::p8_structure::kuna_testjoin::ActionTestJoin::boxed("nodejoin")),
            act!(Box::new(crate::condexe::ActionConditionalExe::new("conditionalexe"))),
            act!(ActionConditionalConst::boxed("analysis")),
        ],
    };

    // --- fullloop ---------------------------------------------------------
    let fullloop = SchedNode::Group {
        flags: REPEAT,
        name: "fullloop",
        children: vec![
            mainloop,
            SchedNode::Pool {
                flags: 0,
                name: "mbapool",
                rules: vec![rrow!("mbalast", "analysis", crate::kuna_mba::RuleMba::last("analysis"))],
            },
            // (kuna) One store for a long that Carmel's pipeline writes as two words. Behind
            // mainloop, whose `kuna_carmelstores` moves the two into the loop iteration that
            // made them.
            SchedNode::Pool {
                flags: REPEAT,
                name: "longstores",
                rules: vec![rrow!("longstore", "typerecovery", crate::kuna_longaccess::RuleLongStore::new("typerecovery"))],
            },
            act!(ActionLikelyTrash::boxed("protorecovery")),
            act!(ActionDirectWrite::boxed("protorecovery_a", true)),
            act!(ActionDirectWrite::boxed("protorecovery_b", false)),
            act!(ActionDeadCode::boxed_narrowing("deadcode")),
            act!(ActionDoNothing::boxed("deadcontrolflow")),
            act!(ActionSwitchNorm::boxed("switchnorm")),
            SchedNode::Action(Box::new(move || {
                Box::new(crate::kuna_loweredswitch::ActionLowerSwitchDetect::with_store(
                    false,
                    "switchnorm",
                    lowered_store_detect.clone(),
                ))
            })),
            act!(Box::new(crate::kuna_stackguard::ActionStripStackGuard::new(false, "returnsplit"))),
            // (kuna) msvcstackguard (option `msvcstackguard`, default-OFF): the
            // Windows sibling of ActionStripStackGuard.  MSVC `/GS` puts the
            // compare inside `__security_check_cookie`, so the guarded function
            // holds no CBRANCH for the glibc matcher to find -- the trigger is the
            // `(cookie ^ SP) ^ SP` cancel handed to the call, and the edit is the
            // delete_call_specs/op_destroy pair rather than an edge removal.
            // Placed next to its sibling so the repeating fullloop re-runs
            // mainloop's RuleIndirectCollapse and dead-code passes over the
            // reduced function before P8 structures it.
            act!(Box::new(crate::kuna_msvcstackguard::ActionStripMsvcStackGuard::new(
                false,
                "returnsplit"
            ))),
            // (kuna) SEFCOM Oxidizer `SecurityCheckRemover` (option `securitycheck`,
            // DIV-82 default-ON): sever the CBRANCH edge to a diverging block whose
            // only call is one of rustc's seven bounds/slice/divide-by-zero panic
            // helpers, and collect the orphan.  Sits next to ActionStripStackGuard
            // because it is the same edge-removal primitive pair on a different
            // trigger; the repeating fullloop re-runs mainloop's dead-code and type
            // passes over the reduced graph before P8 structures it.
            act!(crate::kuna_gobounds::ActionGoBounds::boxed("returnsplit")),
            act!(Box::new(crate::kuna_securitycheck::ActionRemoveSecurityCheck::new(
                false,
                "returnsplit"
            ))),
            // (kuna) the post-SSA Go write-barrier arm fold (option
            // `gowritebarrier`, same judgment as the pre-SSA one-hop fold in
            // mainloop): shared arms and arms whose call result feeds the join
            // phis are only provably bookkeeping once SSA is mature, so this
            // stripper sits with the edge-removal family and lets the repeating
            // fullloop re-run dead-code and type passes over the reduced graph.
            act!(Box::new(crate::kuna_gowbphi::ActionGoWriteBarrierPhi::new(
                false,
                "returnsplit"
            ))),
            // (kuna) devectorize (option `devectorize`, default-OFF): re-roll a
            // vectorized integer reduction -- guard, stride loop with one
            // accumulator per lane, fold, scalar remainder loop -- into its scalar
            // loop by removing the guard's vector edge.  Sits with the edge-removal
            // strippers above for the same reason: the repeating fullloop re-runs
            // mainloop's dead-code passes over the reduced graph before P8
            // structures it.
            act!(Box::new(crate::kuna_devectorize::ActionDevectorize::new(false, "returnsplit"))),
            // (kuna) strlenscan (option `strlenscan`): collapse the loop SLEIGH
            // lifts an inline `repnz scasb` string length to into `strlen`, by
            // giving the loop its final values and removing its back edge and
            // its never-taken count-exhausted exit.  Here with the edge-removal
            // passes above: mainloop has settled the count and the searched byte
            // to constants, and the repeating fullloop folds what it leaves.
            act!(Box::new(crate::kuna_strlenscan::ActionStrlenScan::new(false, "returnsplit"))),
            // (kuna) divsteps (option `divsteps`): a complete TriCore divide-step
            // sequence, one loop per instruction, collapsed into the division by
            // removing the loops' back edges.
            act!(Box::new(crate::kuna_divsteps::ActionDivSteps::new("returnsplit"))),
            // (kuna) repstring (option `repstring`): the same loop shape for
            // `rep movs`, `rep stos` and `repz cmpsb`, collapsed into a copy,
            // fill or compare builtin by removing the edge into the body.
            act!(Box::new(crate::kuna_repstring::ActionRepString::new("returnsplit"))),
            // (kuna) stringcalls (option `stringcalls`): the byte loop MSVC
            // expands strlen, strcmp and strcpy to, collapsed into the call by
            // giving it its final values and removing its back edge.
            act!(Box::new(crate::kuna_strloop::ActionStrLoop::new("returnsplit"))),
            // (kuna) stringcalls: the word and byte halves of an inlined copy
            // are one call, and a copy of a whole string is strcpy or strcat.
            act!(Box::new(crate::kuna_strmerge::ActionStrMerge::new("returnsplit"))),
            // (kuna) stdiomacro (option `stdiomacro`): glibc's inlined
            // putc_unlocked/getc_unlocked diamond becomes the call by turning
            // the `__overflow`/`__uflow` call into the builtin and removing the
            // edge into the fast arm.
            act!(Box::new(crate::kuna_stdiomacro::ActionStdioMacro::new(false, "returnsplit"))),
            // (kuna) threadguard: send a rotated loop's guard skip edge back
            // through the post-loop test gcc threaded it past.
            act!(crate::p8_structure::kuna_threadguard::ActionThreadGuard::boxed("returnsplit")),
            // (kuna) exitjoin (option `exitjoin`): join the identical return
            // blocks a loop's exits reach, once, before the return duplicators.
            act!(crate::p8_structure::kuna_exitjoin::ActionExitJoin::boxed("returnsplit")),
            // (kuna) exitthread (option `exitthread`): send a loop exit gcc
            // jump-threaded past the code after the loop, or into its own copy
            // of that code, back through it.
            act!(crate::p8_structure::kuna_exitthread::ActionExitThread::boxed("returnsplit")),
            act!(ActionReturnSplit::boxed("returnsplit")),
            // (kuna) angr SAILR gotoless `ReturnDuplicatorHigh` (option `returndup`,
            // default-OFF).  Runs right after ActionReturnSplit (the goto-driven
            // ReturnDuplicatorLow analog): for every shared *bare-epilogue* RETURN
            // block that ActionReturnSplit leaves merged (no goto-in edge), duplicate
            // it into each predecessor via the same `node_split` machinery, so the
            // classic `if (c) { body; return X; } return Y;` guard shape structures as
            // per-predecessor early returns instead of one comma-folded exit.  Placed
            // in the `returnsplit` group so its duplicated returns flow through the
            // same merge/naming passes and are re-structured by the next fullloop
            // iteration (and the final ActionBlockStructure).
            act!(crate::p8_structure::kuna_returndup::ActionReturnDup::boxed("returnsplit")),
            // (kuna) `returndup calls`: split a cross-jumped `call f; return`
            // block per predecessor.
            act!(crate::p8_structure::kuna_returndupcalls::ActionReturnDupCalls::boxed("returnsplit")),
            // (kuna) `errtail`: split the error tail gcc cross-jumped between
            // a chain of guard clauses, one copy per guard.
            act!(crate::p8_structure::kuna_errtail::ActionErrTail::boxed("returnsplit")),
            // (kuna) `tailmerge on`: split a merged tail call back per path when
            // its paths pass different arguments.
            act!(crate::p8_structure::kuna_tailmerge::ActionTailMergeSplit::boxed("returnsplit")),
            // (kuna) angr SAILR `ReturnDuplicatorHigh`, per-edge const narrowing (option
            // `earlyreturn`, default-OFF).  Sibling of ActionReturnDup: peels only the
            // CONSTANT arm of a mixed return phi (the guard's `return K`), leaving the
            // variable body return merged — the early-return-guard shape the whole-block
            // returndup gate structurally cannot reach.  branchflip + ifelseflatten do the
            // hoist downstream.
            act!(crate::p8_structure::kuna_earlyreturn::ActionEarlyReturn::boxed("returnsplit")),
            // (kuna) The direct continuation of ActionEarlyReturn: the SAME per-edge const
            // peel (option `switchreturn`, default-OFF), but with the in-edge cap lifted so
            // the WIDE multi-way switch-phi that overflows earlyreturn's 16-edge limit
            // (`switch (x) { case A: v = K0; break; … } return v;` with > 16 cases) is
            // reached too, hoisting each case to its own `return K`.  Registered right after
            // earlyreturn so the narrower pass consumes the ≤16-edge diamonds first.
            act!(crate::p8_structure::kuna_switchreturn::ActionSwitchReturn::boxed("returnsplit")),
            act!(ActionUnjustifiedParams::boxed("protorecovery")),
            act!(ActionStartTypes::boxed("typerecovery")),
            act!(ActionActiveReturn::boxed("protorecovery")),
            SchedNode::Pool {
                flags: 0,
                name: "mbaspellpool",
                rules: vec![rrow!("mbaspell", "analysis", crate::kuna_mba::RuleMba::spelling("analysis"))],
            },
        ],
    };

    // --- universal (the outer restart group) ------------------------------
    SchedNode::RestartGroup {
        flags: ONCE,
        name: UNIVERSAL_NAME,
        max: 1,
        children: vec![
            act!(ActionStart::boxed("base")),
            act!(ActionConstbase::boxed("base")),
            // (kuna) linuxsyscall (option `linuxsyscall`, default-OFF): name the
            // 32-bit Linux `int 0x80` sites.  Placed here, not in mainloop, for
            // two reasons: the pattern is read off the RAW p-code (pre-SSA there
            // is no def-use edge to the `swi` output to follow), and the call spec
            // it builds is input-LOCKED, so it has to exist before ActionFuncLink
            // materializes the argument Varnodes and before ActionExtraPopSetup
            // reads its extrapop.  Inert on every language but x86-32.
            act!(crate::p2_lift::kuna_linuxsyscall::ActionLinuxSyscall::boxed("protorecovery")),
            // (kuna) x64syscall (option `x64syscall`, default-OFF): give the
            // x86-64 `SYSCALL` user-op the Linux ABI's register effects.  Here
            // for the same two reasons as its i386 neighbour above: the op is
            // matched on the RAW p-code, and adding a register read or write to
            // it is only legal before heritage builds SSA.  Inert on every
            // language but x86-64 and on any function with no SYSCALL.
            act!(crate::p2_lift::kuna_x64syscall::ActionX64Syscall::boxed("protorecovery")),
            // (kuna) syscallregs (option `syscallregs`): the same rewrite for the
            // ARM, AArch64, RISC-V, MIPS and PowerPC system-call user-op, here for
            // the same reasons.
            act!(crate::p2_lift::kuna_syscallregs::ActionSyscallRegs::boxed("protorecovery")),
            // (kuna) pebnames (option `pebnames`, default `auto`): map `TEB *teb`
            // over the Windows segment-base register input.  Here because the
            // Symbol must exist before heritage creates the input Varnode, which
            // is when its type and name locks are read.
            act!(crate::p5_types::kuna_pebnames::ActionPebNames::boxed("typerecovery")),
            // (kuna) msvcstrappend (option `msvcstrappend`, default-OFF): collapse
            // an inlined MSVC x64 `std::string` push_back/append capacity diamond
            // into one call.  Here for linuxsyscall's reasons: the diamond is
            // proved over the RAW p-code, and the call it leaves carries a
            // LOCKED prototype that ActionFuncLink must materialize.
            act!(crate::p2_lift::kuna_msvcstrappend::ActionMsvcStrAppend::boxed("protorecovery")),
            act!(crate::kuna_rustprobestack::ActionRustProbestack::boxed("protorecovery")),
            // (kuna) chkstkdarwin (option `chkstkdarwin`, default on): remove the
            // AArch64 calls to `___chkstk_darwin`.  Here for the reason
            // rustprobestack is: the call is matched on the RAW p-code and must be
            // gone before FuncLink gives it trials and heritage kills the argument
            // registers at it.
            act!(crate::kuna_chkstkdarwin::ActionChkstkDarwin::boxed("protorecovery")),
            // (kuna) tailmerge (option `tailmerge`, default on): join the copies
            // of a tail call the compiler made per path. On the raw p-code,
            // before FuncLink gives the calls trials, so one call spec survives.
            act!(crate::p8_structure::kuna_tailmerge::ActionTailMerge::boxed("blockrecovery")),
            act!(ActionNormalizeSetup::boxed("normalanalysis")),
            act!(ActionDefaultParams::boxed("base")),
            SchedNode::Action(Box::new(move || {
                ActionExtraPopSetup::boxed("base", stackspace_index)
            })),
            act!(ActionPrototypeTypes::boxed("protorecovery")),
            act!(ActionFuncLink::boxed("protorecovery")),
            act!(ActionFuncLinkOutOnly::boxed("noproto")),
            fullloop,
            act!(ActionMappedLocalSync::boxed("localrecovery")),
            act!(ActionStartCleanUp::boxed("cleanup")),
            SchedNode::Pool { flags: REPEAT, name: "cleanup", rules: cleanup_rules },
            act!(ActionPreferComplement::boxed("blockrecovery", true)),
            act!(ActionStructureTransform::boxed("blockrecovery", true)),
            act!(ActionNormalizeBranches::boxed("normalizebranches")),
            act!(crate::kuna_armfloatargs::ActionArmFloatArgs::boxed("merge")),
            // (kuna) callguards: a guard byte that no value reaches gets a warning at
            // the call, before merging gives it a variable.
            act!(crate::p4_calls::kuna_callguards::ActionCallGuards::boxed("merge")),
            act!(crate::p9_emit::kuna_returnselector::ActionReturnSelector::boxed("merge")),
            // (kuna) testsink step: a latch test of a carried value tests its
            // stepped value instead, before merging decides the test's flag.
            act!(crate::p8_structure::kuna_teststep::ActionTestStep::boxed("blockrecovery")),
            act!(ActionAssignHigh::boxed("merge")),
            act!(ActionMergeRequired::boxed("merge")),
            act!(ActionMarkExplicit::boxed("merge")),
            act!(ActionMarkImplied::boxed("merge")),
            act!(ActionMergeMultiEntry::boxed("merge")),
            act!(ActionMergeCopy::boxed("merge")),
            act!(ActionDominantCopy::boxed("merge")),
            act!(ActionDynamicSymbols::boxed("dynamic")),
            act!(ActionMarkIndirectOnly::boxed("merge")),
            act!(ActionMergeAdjacent::boxed("merge")),
            act!(ActionMergeType::boxed("merge")),
            act!(ActionHideShadow::boxed("merge")),
            act!(ActionCopyMarker::boxed("merge")),
            act!(crate::p4_calls::kuna_callguards::ActionPlaceCallGuards::boxed("merge")), // (kuna) callguards
            act!(crate::kuna_typevote::ActionTypeVote::boxed("typerecovery")),
            // (kuna) testsink: run a loop latch's statements ahead of the exit test
            // in front of them, so the latch block empties and the late
            // do-nothing pass below removes it.
            // (kuna) headsink: run the statement a loop's latch and its entry
            // both end with once, at the loop top, ahead of testsink so the
            // latch's remaining statements can still move.
            act!(crate::p8_structure::kuna_headsink::ActionHeadSink::boxed("blockrecovery")),
            act!(crate::p8_structure::kuna_testsink::ActionTestSink::boxed("blockrecovery")),
            act!(ActionLateDoNothing::boxed("blockrecovery")),
            act!(ActionBlockStructure::boxed_printed("blockrecovery")),
            act!(ActionPreferComplement::boxed("blockrecovery", false)),
            act!(ActionStructureTransform::boxed("blockrecovery", false)),
            // (kuna, option `branchflip`, default-off) angr-SAILR-style negated-
            // guard branch flip on the FINAL structured tree, after the second
            // `preferComplement` has normalized the positive-flip cases — so we
            // only catch the residual `if (x == 0)` / equality guards.
            act!(ActionBranchFlip::boxed("blockrecovery", false)),
            act!(Box::new(crate::kuna_compareform::ActionPresentCompareForm::new(false, "presentcompare"))),
            act!(ActionOutputPrototype::boxed("localrecovery")),
            act!(ActionInputPrototype::boxed("fixateproto")),
            act!(ActionMapGlobals::boxed("fixateglobals")),
            act!(ActionDynamicSymbols::boxed("dynamic")),
            act!(ActionNameVars::boxed("merge")),
            // (kuna) calltargettype (option `calltargettype`, default-ON): every
            // high is final here, so an indirect call's target takes the
            // function-pointer type its arguments and output state, just before
            // ActionSetCasts checks every use against it.
            act!(crate::kuna_calltargettype::ActionCallTargetType::boxed("typerecovery")),
            act!(ActionSetCasts::boxed("casts")),
            act!(ActionFinalStructure::boxed("blockrecovery")),
            act!(crate::kuna_postinc::ActionPostIncrement::boxed("blockrecovery")),
            // (kuna) angr SAILR return-tail goto-reduction (option `gotoreduce`):
            // call-free return tails at `return`, then return tails with a call
            // (`free(p); return;`) at `on`.  Runs after the tree is final + goto
            // targets labelled.
            act!(crate::p8_structure::kuna_gotoreduce::ActionGotoReduce::boxed("blockrecovery")),
            act!(crate::p8_structure::kuna_taildup::ActionTailDup::boxed("blockrecovery")),
            // (kuna) angr `IfElseFlattener`: after the tree is final + goto
            // targets labelled (and after gotoreduce), drop the `else` arm of a
            // 3-component `if` whose true-clause terminates, re-parenting the
            // else body as a follower (option `ifelseflatten`, default-OFF).
            act!(crate::p8_structure::kuna_ifelseflatten::ActionIfElseFlatten::boxed("blockrecovery")),
            // (kuna) angr SAILR cross-jump reversion (option `crossjumprevert`,
            // default-OFF).  Runs *after* gotoreduce — per the CrossJumpReverter
            // docstring it is the last deoptimization, so return tails are already
            // structured early returns and only true cross-jump tails remain.
            act!(crate::p8_structure::kuna_crossjumpreverter::ActionCrossJumpReverter::boxed("blockrecovery")),
            // (kuna) angr structurer ITE region-dedup (option `dedupitetail`,
            // default-OFF).  The inverse of the duplication passes above: after the
            // tree is final + goto targets labelled, merge a duplicated `if/else`
            // tail (shared prefix/suffix of statement-equivalent leaves across both
            // arms) by hoisting the shared blocks out of the `if`, emitting one copy.
            act!(crate::p8_structure::kuna_dedupitetail::ActionDedupIteTail::boxed("blockrecovery")),
            // (kuna) tailform: choose the wrapped or guard form of each function-tail
            // `if` by the size of its conditional tail (print-tree edit only).
            // (kuna `condfold noreturn`) `if (chain) { R } f();` with `f` not
            // returning prints as `if (!chain) f(); R`, at any depth.
            act!(crate::p8_structure::kuna_fatalchain::ActionFatalChain::boxed("blockrecovery")),
            act!(crate::p8_structure::kuna_retshape::ActionRetShape::boxed("blockrecovery")),
            act!(crate::p8_structure::kuna_tailform::ActionTailForm::boxed("blockrecovery")),
            // (kuna `armtail`) a nested block's last constant guard
            // `if (c) return K; S; return K;` prints `if (!c) { S } return K;`.
            act!(crate::p8_structure::kuna_armtail::ActionArmTail::boxed("blockrecovery")),
            // (kuna `flaghoist`) `if (a) v = K; else if (b) v = K; else { S; v = K2; }`
            // prints `v = K; if (!a && !b) { S; v = K2; }` (print-tree edit only).
            act!(crate::p8_structure::kuna_flaghoist::ActionFlagHoist::boxed("blockrecovery")),
            // (kuna `tailjoin`) `if (c) { A; S; return; } S;` prints `if (c) { A; } S;`
            // (print-only: the arm's copy of `S` is skipped).
            act!(crate::p8_structure::kuna_tailjoin::ActionTailJoin::boxed("blockrecovery")),
            act!(crate::p8_structure::kuna_boolret::ActionBoolRet::boxed("blockrecovery")),
            // (kuna) angr ITERegionConverter (option `iteregion`, default-OFF — a
            // runtime choice).  After the tree is final + goto targets labelled,
            // mark a narrow two-arm assignment diamond (`if (c) v=A; else v=B;`,
            // both arms a single COPY to the same variable) so the S9 printer emits
            // it as a `?:` ternary (`v = c ? A : B;`).  Print-only mark; no p-code
            // is touched, so OFF is byte-identical.
            act!(crate::p8_structure::kuna_iteregion::ActionIteRegion::boxed("blockrecovery")),
            // (kuna) iteboolean (option `iteboolean`, default-OFF - a runtime
            // choice).  Mark a `0`/`1` select diamond whose condition is a folded
            // short-circuit chain so the S9 printer emits `v = (a && b);` instead
            // of the constant if/else P3 RuleConditionalMove cannot fold.
            // Print-only mark; no p-code is touched, so OFF is byte-identical.
            act!(crate::p8_structure::kuna_iteboolean::ActionIteBoolean::boxed("blockrecovery")),
            // (kuna `condfold auto`) `if (a) { if (b) S }` prints `if (a && b) S`.
            act!(crate::p8_structure::kuna_nestand::ActionNestAnd::boxed("blockrecovery")),
            // (kuna `condstmts nest`) `if (a && (f(), b)) S` prints `if (a) { f(); if (b) S }`.
            act!(crate::p8_structure::kuna_condnest::ActionCondNest::boxed("blockrecovery")),
            // (kuna) paramcopyhoist (option `paramcopyhoist`, default-OFF - a runtime
            // choice).  Re-anchors an unmodified incoming parameter's trim COPY in the
            // entry block so its copy-shadow prints with the other parameter spills.
            // Runs LAST, after every HighVariable is final AND the structured tree is
            // final: the Cover legality test sees the variable's complete live range,
            // and no merge or structuring decision can be perturbed by the move --
            // only which basic block's statement list holds the COPY changes.
            act!(crate::p6_variables::kuna_paramcopyhoist::ActionParamCopyHoist::boxed("merge")),
            // (kuna) loweredswitch: once the structure and prototypes are final,
            // withdraw a re-rolled switch the function prints worse with.
            SchedNode::Action(Box::new(move || {
                Box::new(crate::p2_lift::kuna_loweredswitchkeep::ActionLowerSwitchKeep::with_store(
                    "blockrecovery",
                    lowered_store_keep.clone(),
                ))
            })),
            act!(ActionPrototypeWarnings::boxed("protorecovery")),
            act!(ActionStop::boxed("base")),
        ],
    }
}

// =============================================================================
// Build + install
// =============================================================================

/// Build the concrete universal Action tree (materialized from
/// [`universal_sched`]).
pub fn build_universal_action(
    stackspace: Option<Rc<AddrSpace>>,
    stackspace_index: Option<i32>,
    extra_pool_rules: Vec<RuleRow>,
    truncated: bool,
) -> Box<dyn Action> {
    universal_sched(stackspace, stackspace_index, extra_pool_rules, truncated).materialize()
}

/// Install the universal tree and the default root group sets into an
/// [`ActionDatabase`] — the C++ `ActionDatabase::universalAction(conf)` +
/// `buildDefaultGroups()` pair.  After this, `db.set_current("decompile")`
/// derives the filtered "decompile" root (C++ `setCurrent`).
pub fn install_universal(
    db: &mut ActionDatabase,
    stackspace: Option<Rc<AddrSpace>>,
    stackspace_index: Option<i32>,
    extra_pool_rules: Vec<RuleRow>,
    truncated: bool,
) {
    crate::action::build_default_groups(db);
    let lowered_store = db.kuna_lowered_switch.clone();
    db.set_universal(
        universal_sched_with(stackspace, stackspace_index, extra_pool_rules, truncated, lowered_store).materialize(),
    );
}

#[cfg(test)]
mod tests;
