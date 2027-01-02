//! (kuna) A symbol's data-type as the Ghidra client can read it.
//!
//! The client finds a named type by its id: in its database, or among its
//! built-ins. A type kuna made up itself (`struct_0`) carries a hash of its name
//! there, which finds nothing. That is harmless under a pointer, but a symbol
//! left without a type fails the whole function, and the window shows no C. The
//! client reads an unnamed type by its size instead, so a symbol of such a type
//! is sent as one, and arrives as undefined bytes. The C names the type either way.

use kuna_base::error::KunaResult;
use kuna_base::marshal::{Encoder, ATTRIB_METATYPE, ATTRIB_NAME, ATTRIB_SIZE};

use crate::dtype::Datatype;

impl Datatype {
    /// Did kuna make this type up, so that no client knows its id?
    pub fn is_invented(&self) -> bool {
        !self.is_core_type() && !self.get_name().is_empty() && self.get_id() == Datatype::hash_name(self.get_name())
    }

    /// [`Self::encode_ref`] for the type of a symbol or its variable.
    pub fn encode_symbol_ref(&self, encoder: &mut dyn Encoder) -> KunaResult<()> {
        if !self.is_invented() {
            return self.encode_ref(encoder);
        }
        let elem_type = &crate::prettyprint::ids::ELEM_TYPE;
        encoder.open_element(elem_type);
        encoder.write_string(&ATTRIB_NAME, b"");
        encoder.write_signed_integer(&ATTRIB_SIZE, self.get_size() as i64);
        encoder.write_string(&ATTRIB_METATYPE, b"struct");
        encoder.close_element(elem_type);
        Ok(())
    }
}
