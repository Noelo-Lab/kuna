struct U { char a; int : 3; char u; };
struct WU { char c; struct U s; char after; };
struct Z { char a; int : 0; char z; };
struct WZ { struct Z s; char after; };
char get_wu_after(struct WU *p);
char get_wu_su(struct WU *p);
char get_wz_after(struct WZ *p);
