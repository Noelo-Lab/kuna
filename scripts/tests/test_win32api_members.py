import unittest

from scripts.win32api import gen


def flags(members, known):
    return gen.members_text("f", 4, members, known)


class FlagNamesTests(unittest.TestCase):
    def test_names_of_one_value_that_mean_different_things_name_nothing(self):
        members = [("WS_OVERLAPPED", 0), ("WS_TABSTOP", 0x10000), ("WS_GROUP", 0x20000), ("WS_MAXIMIZEBOX", 0x10000),
                   ("WS_MINIMIZEBOX", 0x20000), ("WS_SYSMENU", 0x80000), ("WS_CAPTION", 0xc00000),
                   ("WS_TILEDWINDOW", 0xcf0000), ("WS_OVERLAPPEDWINDOW", 0xcf0000), ("WS_CHILD", 0x40000000)]
        known = {n: set() for n, _ in members}
        known["WS_OVERLAPPEDWINDOW"] = {"WS_OVERLAPPED", "WS_CAPTION", "WS_SYSMENU", "WS_MINIMIZEBOX", "WS_MAXIMIZEBOX"}
        known["WS_TILEDWINDOW"] = {"WS_OVERLAPPEDWINDOW"}
        # 0x10000 and 0x20000 are a control's tab stop and group, or a window's boxes: no name; the
        # composite keeps its name, the one the other is defined as, and zero its one name.
        self.assertEqual(flags(members, known), "f4;WS_OVERLAPPED=0,WS_SYSMENU=80000,WS_CAPTION=c00000,"
                                                "WS_OVERLAPPEDWINDOW=cf0000,WS_CHILD=40000000")

    def test_a_number_that_holds_such_a_value_names_nothing(self):
        members = [("DFCS_CAPTIONCLOSE", 0), ("DFCS_BUTTONCHECK", 0), ("DFCS_CAPTIONMIN", 1), ("DFCS_BUTTONRADIOIMAGE", 1),
                   ("DFCS_SCROLLCOMBOBOX", 5), ("DFCS_CAPTIONHELP", 4), ("DFCS_BUTTONRADIO", 4), ("DFCS_PUSHED", 0x200)]
        self.assertEqual(flags(members, {n: set() for n, _ in members}), "f4;DFCS_PUSHED=200")

    def test_aliases_keep_the_name_they_are_defined_as(self):
        members = [("MB_OK", 0), ("MB_APPLMODAL", 0), ("MB_ICONSTOP", 0x10), ("MB_ICONHAND", 0x10), ("MB_ICONERROR", 0x10),
                   ("MB_ICONQUESTION", 0x20)]
        known = {n: set() for n, _ in members}
        known["MB_ICONSTOP"] = known["MB_ICONERROR"] = {"MB_ICONHAND"}
        self.assertEqual(flags(members, known), "f4;MB_OK=0,MB_ICONHAND=10,MB_ICONQUESTION=20")
        # Two names spelled with a third of the same value are aliases too.
        members = [("A_ONE", 1), ("A_TWO", 1), ("A_BASE", 1), ("A_FOUR", 4)]
        known = {"A_ONE": {"A_BASE"}, "A_TWO": {"A_BASE"}, "A_BASE": set(), "A_FOUR": set()}
        self.assertEqual(flags(members, known), "f4;A_BASE=1,A_FOUR=4")

    def test_a_member_of_another_set_is_left_out(self):
        members = [("WS_ACTIVECAPTION", 1), ("WS_VISIBLE", 0x10000000), ("WS_CHILD", 0x40000000)]
        self.assertEqual(flags(members, {n: set() for n, _ in members}), "f4;WS_VISIBLE=10000000,WS_CHILD=40000000")
        # ChangeMenu's operations share bits with the flags the other menu calls take.
        members = [("MF_BYCOMMAND", 0), ("MF_INSERT", 0), ("MF_STRING", 0), ("MF_CHANGE", 0x80), ("MF_HILITE", 0x80),
                   ("MF_REMOVE", 0x1000), ("MF_DEFAULT", 0x1000), ("MF_HELP", 0x4000), ("MF_RIGHTJUSTIFY", 0x4000)]
        self.assertEqual(flags(members, {n: set() for n, _ in members}),
                         "f4;MF_BYCOMMAND=0,MF_HILITE=80,MF_DEFAULT=1000,MF_RIGHTJUSTIFY=4000")

    def test_families_sharing_a_bit_still_drop_it_and_its_holders(self):
        members = [("FILE_ATTRIBUTE_READONLY", 1), ("PIPE_ACCESS_INBOUND", 1), ("PIPE_ACCESS_DUPLEX", 3),
                   ("FILE_ATTRIBUTE_HIDDEN", 2), ("FILE_ATTRIBUTE_SYSTEM", 4)]
        known = {n: set() for n, _ in members}
        self.assertEqual(flags(members, known), "f4;FILE_ATTRIBUTE_HIDDEN=2,FILE_ATTRIBUTE_SYSTEM=4")


class EnumerationNamesTests(unittest.TestCase):
    def test_zero_of_a_status_is_its_success(self):
        members = [("STATUS_WAIT_0", 0), ("STATUS_SUCCESS", 0), ("STATUS_TIMEOUT", 0x102)]
        text = gen.members_text("c", 4, members, {n: set() for n, _ in members})
        self.assertEqual(text, "c4;STATUS_SUCCESS=0,STATUS_TIMEOUT=102")


if __name__ == "__main__":
    unittest.main()
