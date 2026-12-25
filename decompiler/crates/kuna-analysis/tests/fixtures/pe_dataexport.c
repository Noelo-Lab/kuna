/* pe_dataexport fixture: a DLL that exports data and no code, linked with no
 * COFF symbol table, so its export table is all that names the two objects.
 * pe_dataexport.def exports `exported_counter` a second time as
 * `counter_alias`. */
int exported_counter = 42;
const char exported_name[] = "kuna";
