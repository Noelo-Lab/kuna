//! Fix `narrowing_cast`: a `checkcast` to a class its operand's type is not
//! a subtype of is written. Vineflower decided a cast under a generic target
//! or of a generic operand by the target alone, so `Collection<String> c =
//! (ArrayList<String>) list` printed `c = list` and `(ArrayList<E>) s.get()`
//! printed `(Collection<E>) s.get()`: text that no longer throws the
//! `ClassCastException` the class file does. Java text only: kotlinc casts
//! the value of an inlined generic function to the type its call site
//! expects, which the Kotlin text does not write.

use crate::code_type::CodeType;
use crate::exprent::Exprent;
use crate::function_exprent::FunctionType;
use crate::var_type::{instance_of, VarType};

/// Whether the cast of `value`, of the class type `right`, to `cast` can
/// fail: one of the cast's types has more array dimensions, or is a class at
/// the same dimensions that `right`'s class is not known to be a subtype of.
/// A lambda or method reference is of every type of its intersection cast.
pub(crate) fn narrows(value: Exprent, right: &VarType, cast: &[VarType]) -> bool {
    right.type_ == CodeType::Object
        && !crate::fixes::kt_util::writing_kotlin()
        && !is_lambda(value)
        && cast.iter().any(|c| {
            c.array_dim > right.array_dim
                || c.array_dim == right.array_dim
                    && c.type_ == CodeType::Object
                    && !instance_of(&right.value, &c.value)
        })
}

/// Whether `e` is a lambda or method reference, under casts.
fn is_lambda(mut e: Exprent) -> bool {
    loop {
        if let Some(created) = e.try_as_new() {
            return created.is_lambda();
        }
        match e.try_as_function().filter(|f| f.get_func_type() == FunctionType::Cast) {
            Some(f) => e = f.get_lst_operands().get(0),
            None => return false,
        }
    }
}
