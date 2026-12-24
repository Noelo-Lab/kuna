! callargs_delayslot_sparc64: a branch whose delay slot sets the flags for the next one.
!
! live(p, sel) is gcc -O2's `if (sel == 1) return 3; if (sel == 2) return *p; return 7;`: `bpe` tests
! `cmp sel,1`, and `cmp sel,2` runs in its delay slot. The callee walk took the flags of the second compare
! for the first branch's, found the path to the load of p infeasible, and use's call printed `live()`.
	.text
	.align	4
	.type	live,#function
live:
	cmp	%o1, 1
	be,pn	%xcc, .L3
	 cmp	%o1, 2
	be,pn	%xcc, .L2
	 mov	7, %g1
	retl
	 mov	%g1, %o0
.L2:
	ldx	[%o0], %g1
	retl
	 mov	%g1, %o0
.L3:
	mov	3, %g1
	retl
	 mov	%g1, %o0
	.size	live, .-live
	.type	slot,#function
slot:
	sllx	%o0, 3, %g1
	retl
	 add	%o0, %g1, %o0
	.size	slot, .-slot
	.globl	use
	.type	use,#function
use:
	save	%sp, -176, %sp
	call	slot
	 mov	%i0, %o0
	call	live
	 mov	%i1, %o1
	ret
	 restore	%o0, 1, %o0
	.size	use, .-use
