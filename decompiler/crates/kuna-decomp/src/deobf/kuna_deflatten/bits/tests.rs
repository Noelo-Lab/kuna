use super::*;

fn atom(number: u64) -> Atom {
    Atom {
        at: (number, 0),
        input: None,
    }
}

fn input(number: u64) -> Rc<Bits> {
    Rc::new(Bits::of(atom(number), 0xffff_ffff))
}

fn number(value: u64) -> Rc<Bits> {
    Rc::new(Bits::constant(value))
}

fn apply(opc: OpCode, at: u64, inputs: &[Rc<Bits>]) -> Rc<Bits> {
    Rc::new(Bits::result(opc, 4, 4, inputs, atom(at)))
}

fn product_with_the_number_before(x: &Rc<Bits>) -> Rc<Bits> {
    let before = apply(CPUI_INT_SUB, 10, &[Rc::clone(x), number(1)]);
    apply(CPUI_INT_MULT, 11, &[before, Rc::clone(x)])
}

#[test]
fn product_of_neighbours_is_even() {
    let product = product_with_the_number_before(&input(1));
    let odd = apply(CPUI_INT_AND, 12, &[Rc::clone(&product), number(1)]);
    assert_eq!(odd.as_constant(), Some(0));
    assert_eq!(product.as_constant(), None);
    let of_two_inputs = apply(CPUI_INT_MULT, 13, &[input(1), input(2)]);
    let odd = apply(CPUI_INT_AND, 14, &[of_two_inputs, number(1)]);
    assert_eq!(odd.as_constant(), None);
}

#[test]
fn and_hidden_behind_a_random_constant_is_still_even() {
    let product = product_with_the_number_before(&input(1));
    let random = number(0x5eed_1234);
    let flipped = apply(
        CPUI_INT_XOR,
        20,
        &[number(!1 & 0xffff_ffff), random.clone()],
    );
    let left = apply(CPUI_INT_XOR, 21, &[product.clone(), flipped]);
    let left = apply(CPUI_INT_XOR, 22, &[left, random]);
    let odd = apply(CPUI_INT_AND, 23, &[left, product]);
    assert_eq!(odd.as_constant(), Some(0));
}

#[test]
fn one_bit_alone_decides_a_comparison_with_zero() {
    let bit = apply(CPUI_INT_AND, 30, &[input(1), number(1)]);
    let clear = Bits::result(CPUI_INT_EQUAL, 1, 4, &[bit.clone(), number(0)], atom(31));
    let set = Bits::result(CPUI_INT_NOTEQUAL, 1, 4, &[bit, number(0)], atom(32));
    assert_eq!(clear.xor(&set).as_constant(), Some(1));
    let set_bit = apply(CPUI_INT_OR, 33, &[input(1), number(8)]);
    let zero = Bits::result(CPUI_INT_EQUAL, 1, 4, &[set_bit, number(0)], atom(34));
    assert_eq!(zero.as_constant(), Some(0));
}

fn widened(x: &Rc<Bits>, at: u64) -> Rc<Bits> {
    let inputs = [Rc::clone(x)];
    Rc::new(Bits::result(CPUI_INT_SEXT, 8, 4, &inputs, atom(at)))
}

#[test]
fn product_of_neighbours_is_even_when_both_are_sign_extended() {
    let x = input(1);
    let before = apply(CPUI_INT_SUB, 40, &[Rc::clone(&x), number(1)]);
    let wide = [widened(&x, 41), widened(&before, 42)];
    let product = Rc::new(Bits::result(CPUI_INT_MULT, 8, 8, &wide, atom(43)));
    let low = [product, number(0)];
    let low = Rc::new(Bits::result(CPUI_SUBPIECE, 4, 8, &low, atom(44)));
    let odd = apply(CPUI_INT_AND, 45, &[low, number(1)]);
    assert_eq!(odd.as_constant(), Some(0));
}

#[test]
fn sign_extension_copies_the_sign_bit_of_every_term() {
    for value in [0u32, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_fff3] {
        let wide = widened(&number(value as u64), 50).as_constant();
        assert_eq!(wide, Some(value as i32 as i64 as u64));
    }
    let high_bit = apply(CPUI_INT_AND, 51, &[input(1), number(0x8000_0000)]);
    let wide = widened(&high_bit, 52);
    assert_eq!(wide.possible(), 0xffff_ffff_8000_0000);
}

#[test]
fn settled_bits_hold_for_every_input() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let choices = [
        CPUI_INT_XOR,
        CPUI_INT_AND,
        CPUI_INT_OR,
        CPUI_INT_ADD,
        CPUI_INT_SUB,
        CPUI_INT_MULT,
    ];
    let concrete = |opc, a: u32, b: u32| match opc {
        CPUI_INT_XOR => a ^ b,
        CPUI_INT_AND => a & b,
        CPUI_INT_OR => a | b,
        CPUI_INT_ADD => a.wrapping_add(b),
        CPUI_INT_SUB => a.wrapping_sub(b),
        _ => a.wrapping_mul(b),
    };
    let mut settled = 0;
    for _ in 0..3000 {
        let samples: Vec<[u32; 2]> = (0..8)
            .map(|_| [below(1 << 32) as u32, below(1 << 32) as u32])
            .collect();
        let mut values: Vec<(Rc<Bits>, Vec<u32>)> = vec![
            (input(1), samples.iter().map(|s| s[0]).collect()),
            (input(2), samples.iter().map(|s| s[1]).collect()),
        ];
        for constant in [1, 0xffff_fffe, 2 * below(1 << 31) + 1] {
            values.push((number(constant), vec![constant as u32; 8]));
        }
        for at in 0..9 {
            let (a, b) = (below(values.len() as u64), below(values.len() as u64));
            let opc = choices[below(6) as usize];
            let (a, b) = (&values[a as usize], &values[b as usize]);
            let bits = apply(opc, 100 + at, &[Rc::clone(&a.0), Rc::clone(&b.0)]);
            let results: Vec<u32> =
                a.1.iter()
                    .zip(&b.1)
                    .map(|(&a, &b)| concrete(opc, a, b))
                    .collect();
            let fixed = !bits.undecided();
            for &result in &results {
                assert_eq!(result as u64 & fixed, bits.constant_part() & fixed);
            }
            settled += usize::from(bits.as_constant().is_some());
            values.push((bits, results));
        }
    }
    assert!(settled > 100, "only {settled} results were settled");
}
