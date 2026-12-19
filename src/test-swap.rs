// test suite for swap solver. (included at bottom of  swap.rs)

// -- XSDebug ------------------------------------------------------------------

#[test] fn test_xsdebug() {
  let mut xsd = XSDebug::new("abcvw");
  let (a, b, v) = (xsd.xid("a"), xsd.xid("b"), xsd.xid("v"));
  let x = xsd.xid("abv?");
  assert_eq!(xsd.ite(v,b,a), x);
  let (y,w) = (xsd.xid("acv?"), xsd.xid("w"));
  let z = xsd.ite(w,y,x);
  assert_eq!(xsd.fmt(z), "abv? acv? w? "); }

// -- VhlScaffold ------------------------------------------------------------

#[cfg(test)]
fn check_swap(old:&str, new:&str) {
  let mut xsd = XSDebug::new("abcdvw");
  let (v, x) = (xsd.vid('v'), xsd.xid(old));
  xsd.xs.swap(v);
  assert_eq!(xsd.fmt(x), new.to_string(), "unexpected results after swap.")}

#[test] fn test_swap() {
  check_swap("abv? cdv? w?", "acw? bdw? v? ");
  check_swap("abv? acv? w?", "abcw? v? ");
  check_swap("a abv? w?", "aabw? v? ");
  check_swap("abv? b w?", "abw? bv? "); }

#[test] fn test_tbl() {
  let mut xsd = XSDebug::new("abcd");
  let x = xsd.xid("a 1 b? 0 c?");
  let o = crate::nid::O; let i = crate::nid::I;
  assert_eq!(xsd.xs.tbl(x, None), vec![o,i,i,i, o,o,o,o]);
  let a = xsd.xid("a");
  assert_eq!(xsd.xs.tbl(x, Some(VID::var(0))), vec![a,i,o,o]);
  let y = xsd.xid("a 1 b?");
  assert_eq!(xsd.xs.tbl(x, Some(VID::var(1))), vec![y,o]);
  assert_eq!(xsd.xs.tbl(x, Some(VID::var(2))), vec![x]);
  assert_eq!(xsd.xs.tbl(x, Some(VID::var(3))), vec![x]);}

#[test] fn test_tbl_inv() {
  let mut xsd = XSDebug::new("abcd");
  let x = xsd.xid("a 1 b? 0 c?");
  let o = crate::nid::O; let i = crate::nid::I;
  assert_eq!(xsd.xs.tbl(!x, None), vec![i,o,o,o, i,i,i,i]);
  let a = xsd.xid("a");
  assert_eq!(xsd.xs.tbl(!x, Some(VID::var(0))), vec![!a,o,i,i]);
  let y = xsd.xid("a 1 b?");
  assert_eq!(xsd.xs.tbl(!x, Some(VID::var(1))), vec![!y,i]);
  assert_eq!(xsd.xs.tbl(!x, Some(VID::var(2))), vec![!x]);
  assert_eq!(xsd.xs.tbl(!x, Some(VID::var(3))), vec![!x]);}

#[test] fn test_tbl_skip() {
  // this bdd skips over the 'b' row
  let mut xsd = XSDebug::new("abc");
  let x = xsd.xid("a a! c?");
  let o = crate::nid::O; let i = crate::nid::I;
  assert_eq!(xsd.xs.tbl(x, None), vec![o,i,o,i, i,o,i,o]);}

#[test] fn test_untbl() {
  let mut xsd = XSDebug::new("abc");
  assert_eq!(xsd.run(" 01#"), "a");
  assert_eq!(xsd.run(".10#"), "a!");
  assert_eq!(xsd.run(".0101#"), "a");
  assert_eq!(xsd.run(".0111#"), "a1b? ");
  assert_eq!(xsd.run(".01b#"), "b"); }

#[test] fn test_untbl_base() {
  let mut xsd = XSDebug::new("abc");
  assert_eq!(xsd.run(" 01b#"), "b");
  assert_eq!(xsd.run(".10b#"), "b!");
  assert_eq!(xsd.run(".0101b#"), "b");
  assert_eq!(xsd.run(".0111b#"), "b1c? ");
  assert_eq!(xsd.run(".01c#"), "c"); }

// -- SwapSolver --------------------------------------------------------------

/// Mini-test framework.
/// replace v with src in dst, and check that it gives goal
/// vids format is "c|d|s", where:
///    c lists the character names for all variables
///    d lists the initial order of those variables in dst
///    s lists the initial order of those variables in src
#[cfg(test)]
fn check_sub(vids:&str, dst_s:&str, v:char, src_s:&str, goal:&str) {

  let mut dst = XSDebug::new("");
  let mut src = XSDebug::new("");
  let mut expected_order = "";

  // global map of all variables for this test
  let mut cv:HashMap<char,usize> = HashMap::new();
  let mut phase = 0;
  for (i,c) in  vids.char_indices() {
    if c == '|' { phase += 1 }
    else { match phase {
      0 => { cv.insert(c, i); },
      1 => dst.var(*cv.get(&c).expect("bad entry in dst vars"), c),
      2 => src.var(*cv.get(&c).expect("bad entry in src vars"), c),
      3 => {
        let mut parts = vids.split('|');
        expected_order = (if c=='=' { parts.next() } else { parts.last() }).unwrap();
        break },
      _ => panic!("too many '|' chars encountered!") }}}

  println!("building dst");
  let dx = dst.xid(dst_s);
  let rv = dst.vid(v);

  println!("building src");
  let sx = src.xid(src_s);

  // perform the substitution
  let (ss, xid) = {
    let mut ss = SwapSolver::new(); ss.init(rv);
    ss.dst = dst.xs; ss.dx = dx;
    ss.src = src.xs; ss.sx = sx;
    let xid = ss.sub();
    (ss, xid)};

  dst.xs = ss.dst; // move result back to the debugger for inspection.
  // all vars should now be in dst.xs, but we copy the names so fmt knows what to call them.
  for (&c, &i) in cv.iter() { if !dst.cv.contains_key(&c) { dst.name_var(VID::var(i as u32), c) }}
  assert_eq!(dst.vids(), expected_order, "unexpected vid ordering at end");
  assert_eq!(dst.fmt(xid), dst.run(goal));}

#[test] fn test_sub_simple_0() {
  check_sub("xy|x|y|y", "x", 'x', "y", "y") }

#[test] fn test_sub_simple_1() {
  // goal: 'vxy?   v w %'
  // sets:   sv: w   dv: xy v:v     n: /  s:w d:xy
  // perm:   wvxy > wxvy > xwvy > xwyv > xywv > xyvw
  //   wxy?
  //   wxy? wxy? w?     // decompose on w
  //   0xy? 1xy? w?     // eval w
  //   0xy? 0x!y?! w?   // how fmt displays inverted xids.   !! have format not do this?
  check_sub("wvxy|vxy|w|xyw", "vxy?", 'v', "w", "0xy? 1xy? w?")}

/// test for subbing in two new variables
#[test] fn test_two_new() {
  // # vars: "abxyz"
  // # syntax: x y v %   <---> replace v with y in x
  // xy* --> x0y?   # and
  // xy^ --> x!xy?  # xor
  // xy+ --> 1xy?   # or
  // expect: z    xy* z %  --> xy*
  // expect: abz? xy* z %  --> abx? a y?
  // ab(x0y?) ab(x0y?) (x0y)?
  // ab(x0y?) ab(x0y?) (x0y)? ab(x0y?) ab(x0y?) (x0y)? y?
  // ab(x00?) ab(x00?) (x00)? ab(x01?) ab(x01?) (x01)? y?
  // abx?     abx?      x?    ab0?     ab0?      0? y?
  //                    abx?    ab0?   y?
  // abx? ay?
  check_sub("abzxy|abz|xy|abxy", "abz?", 'z', "x0y?", "abx? ay?")}

/// test for subbing in two existing variables.
/// This test is also interesting because in the process of running it,
/// one of the variables cancels out.
#[test] fn test_two_old() {
  //   xyz?    z!zx? y%             #  groups: d={}, v={y}, s={}, n={xz}
  // = xyz?   (z!zx? z!zx? z?) y%   # nothing changes for d, reorder src
  // = xyz?  (0!0x? 1!1x? z?) y%
  // = xyz?  (10x? 01x? z?) y%
  // = xyz?  (x!xz?) y%
  // = x(x!xz?)z?
  // = x(x!xz?)z? x(x!xz?)z? z?
  // = x(x!x0?)0? x(x!x1?)1? z?
  // = x (x!x1?) z?
  // = x x z?
  // = x
  // !! if the final order breaks on this test due to a regroup() change, it's okay: z isn't used.
  check_sub("xyz|xyz|zx|xz", "xyz?", 'y', "z!zx?", "x")}

/// test for subbing in one new variable
#[test] fn test_one_new() {
  //                                   wy^
  //   w!     w    y?                  xw*   y%
  // = w!     w    y?  w0x?  y%
  // = (w!wy? w!wy? w?)  (w0x? w0x?w?) y%   # reorder as yxw
  // = (0!0y? 1!1y? w?)  (00x? 10x?w?) y%
  // = y!yw?  (0x!w?) y%
  // = (0x!w?)! (0x!w?) w?
  // = (0x!0?)! (0x!1?) w?
  // = (0)! (x!) w?
  // = 1x!w?
  // = 0xw?!
  check_sub("wyx|wy|wx|xw", "w!wy?", 'y', "w0x?", "0xw?!")}

// -- wtov ---------------------------------------------------------------------

#[test] fn check_wtov_simple() {
  let v = NID::ixn(1);
  let w = NID::ixn(2);
  let io = crate::vhl::HiLo::new(nid::I, nid::O);
  let mut ru = VhlRow::new(); ru.hm.insert(io, IxRc{ ix:v, irc: 1, erc:0 });
  let mut rd = VhlRow::new(); rd.hm.insert(io, IxRc{ ix:w, irc: 1, erc:0 });
  let mut worker = SwapWorker::new(WID::default());
  let res = worker.set_ru(VID::var(0), ru).set_rd(VID::var(1), rd).gather_umovs();
  assert_eq!(0, res.len());}

#[test] fn check_swap_merge() {
  // the point here is that utuu! becomes uutu! after the swap
  // so refcount of u should drop by 1.
  // TODO: assert that the refcount of u actually drops by 1.
  let mut xsd = XSDebug::new("tuvw");
  let top = xsd.xid("utv? uu!v? w?");
  let v = xsd.cv[&'v'];
  xsd.xs.swap(v);
  assert_eq!(xsd.fmt(top), "utu!w? v? ")}

#[test] fn test_fun_tbl() {
  use crate::ops; let o = crate::nid::O; let i = crate::nid::I;
  let result = fun_tbl(ops::AND.to_nid());
  assert_eq!(result, vec![o,o,o,i])}


// -- SwapSolver regroup tests ------------------------------------------------

#[cfg(test)] macro_rules! s {
  { } => { HashSet::new() };
  {$( $x:expr ),+ } => {{ let mut tmp = HashSet::new(); $( tmp.insert($x); )* tmp }};}
// Test for plan_regroup disabled - uses original algorithm with complex cursor logic
// #[test] fn test_plan_regroup() { ... }

/// Regression test for bug #12: reordering operation does not complete
/// This test creates a simpler permutation that exercises the algorithm.
#[test] fn test_regroup_bug_12_regression() {
  // Create a scaffold with 4 variables
  let mut xs = VhlScaffold::new();
  let vars: Vec<VID> = (0..4).map(|i| VID::var(i)).collect();

  // Push variables in order [0,1,2,3]
  for &v in &vars {
    xs.push(v);
    // Add a simple node for each variable so the row isn't empty
    xs.add(v, nid::I, nid::O, true);
  }

  // Target groups: [{2,0}, {3,1}]
  // After sorting by vid_ix: [0,2], [1,3]
  // Expected final order: [0,2,1,3]
  let groups = vec![
    s![vars[2], vars[0]],
    s![vars[3], vars[1]]
  ];

  // This tests swapping where variables need to pass through each other
  xs.regroup(groups);

  // Verify the final ordering is correct
  let expected_order = vec![vars[0], vars[2], vars[1], vars[3]];
  assert_eq!(xs.vids, expected_order,
    "Bug #12: regroup() did not achieve the expected variable ordering");
}

/// Another regression test for bug #12 with an interleaved pattern
/// This pattern requires many variables to "pass through" each other
#[test] fn test_regroup_bug_12_interleaved() {
  let mut xs = VhlScaffold::new();
  let vars: Vec<VID> = (0..8).map(|i| VID::var(i)).collect();

  // Push variables in order [0,1,2,3,4,5,6,7]
  for &v in &vars {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Target groups: [{7,5,3,1}, {6,4,2,0}]
  // After sorting by vid_ix: [1,3,5,7], [0,2,4,6]
  // Expected final order: [1,3,5,7,0,2,4,6]
  // This is a particularly challenging pattern because odd and even indices swap places
  let groups = vec![
    s![vars[7], vars[5], vars[3], vars[1]],
    s![vars[6], vars[4], vars[2], vars[0]]
  ];

  xs.regroup(groups);

  let expected_order = vec![vars[1], vars[3], vars[5], vars[7], vars[0], vars[2], vars[4], vars[6]];
  assert_eq!(xs.vids, expected_order,
    "Bug #12: regroup() failed on interleaved pattern");
}

/// Regression test for bug #22: the sequential fallback used by `regroup()`
/// must be able to complete an arbitrary permutation on its own. `arrange_vids`
/// relies on `regroup()` leaving the scaffold fully ordered; if the parallel
/// swarm can't finish (warning-and-return path), the sequential path has to
/// take over and finish the job. This exercises `regroup_finish_sequential`
/// directly on a full-reverse permutation.
#[test] fn test_regroup_finish_sequential_reverse() {
  let mut xs = VhlScaffold::new();
  let vars: Vec<VID> = (0..5).map(|i| VID::var(i)).collect();
  for &v in &vars {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }
  // Target: each var in its own singleton group, reversed.
  // Current: [v0..v4] → target: [v4, v3, v2, v1, v0]
  let groups: Vec<HashSet<VID>> = vars.iter().rev().map(|&v| s![v]).collect();
  xs.regroup_finish_sequential(&groups);
  let expected_order: Vec<VID> = vars.iter().rev().cloned().collect();
  assert_eq!(xs.vids, expected_order,
    "sequential regroup fallback did not produce the expected order");
  // A fresh plan against the same groups should now be empty.
  let plan_after = xs.plan_regroup(&groups);
  assert!(plan_after.is_empty(),
    "Bug #22: sequential fallback left {} moves unfinished: {:?}",
    plan_after.len(), plan_after);
}

/// Regression test for bug #22: the sequential fallback must also work when
/// the target groups contain more than one vid each (the usual `arrange_vids`
/// pattern of `[d, {rv}, n]`).
#[test] fn test_regroup_finish_sequential_groups() {
  let mut xs = VhlScaffold::new();
  let vars: Vec<VID> = (0..6).map(|i| VID::var(i)).collect();
  for &v in &vars {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }
  // Current: [v0, v1, v2, v3, v4, v5]
  // Groups bottom-to-top: d={v1,v4}, rv={v2}, n={v0,v3,v5}
  // Preserving current relative order inside each group:
  //   d → [v1, v4], rv → [v2], n → [v0, v3, v5]
  // Expected: [v1, v4, v2, v0, v3, v5]
  let groups = vec![
    s![vars[1], vars[4]],
    s![vars[2]],
    s![vars[0], vars[3], vars[5]],
  ];
  xs.regroup_finish_sequential(&groups);
  let expected_order = vec![vars[1], vars[4], vars[2], vars[0], vars[3], vars[5]];
  assert_eq!(xs.vids, expected_order,
    "sequential regroup fallback did not produce the expected grouped order");
  let plan_after = xs.plan_regroup(&groups);
  assert!(plan_after.is_empty(),
    "Bug #22: sequential fallback left {} moves unfinished: {:?}",
    plan_after.len(), plan_after);
}

/// Unit tests for the should_swap function
/// Tests all the edge cases of the swap decision logic
#[test] fn test_should_swap_both_moving_up() {
  // When both variables are moving up, should NOT swap (prevents infinite loop)
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);
  let v3 = VID::var(3);

  // Push in order [v0, v1, v2, v3] (bottom to top)
  for &v in &[v0, v1, v2, v3] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: v0 wants to go from 0→2, v1 wants to go from 1→3
  // Both moving up
  let mut plan = HashMap::new();
  plan.insert(v0, 2);
  plan.insert(v1, 3);

  // v0 (at 0, wants 2) trying to swap with v1 (at 1, wants 3) - both up
  assert!(!xs.should_swap(v0, v1, &plan),
    "Both moving up: should NOT swap");
}

#[test] fn test_should_swap_both_moving_down() {
  // When both variables are moving down, should NOT swap
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);
  let v3 = VID::var(3);

  for &v in &[v0, v1, v2, v3] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: v2 wants to go from 2→0, v3 wants to go from 3→1
  // Both moving down
  let mut plan = HashMap::new();
  plan.insert(v2, 0);
  plan.insert(v3, 1);

  // v2 (at 2, wants 0) trying to swap with v3 (at 3, wants 1) - both down
  assert!(!xs.should_swap(v2, v3, &plan),
    "Both moving down: should NOT swap");
}

#[test] fn test_should_swap_opposite_directions_improves() {
  // When moving opposite directions and swap improves distance, should swap
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);
  let v3 = VID::var(3);

  for &v in &[v0, v1, v2, v3] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: v1 wants to go from 1→3 (up), v2 wants to go from 2→0 (down)
  // Opposite directions, swap helps both
  let mut plan = HashMap::new();
  plan.insert(v1, 3);
  plan.insert(v2, 0);

  // v1 at 1 wants 3 (distance 2), v2 at 2 wants 0 (distance 2) - total 4
  // After swap: v1 at 2 wants 3 (distance 1), v2 at 1 wants 0 (distance 1) - total 2
  assert!(xs.should_swap(v1, v2, &plan),
    "Opposite directions with improved distance: should swap");
}

#[test] fn test_should_swap_opposite_directions_no_improvement() {
  // When moving opposite directions but swap doesn't improve distance, should NOT swap
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);
  let v3 = VID::var(3);

  for &v in &[v0, v1, v2, v3] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: v0 wants to go from 0→1 (up by 1), v3 wants to go from 3→2 (down by 1)
  // But they're not adjacent, so let's test v1 and v2 with targets that don't help
  // v1 at 1 wants 2 (up), v2 at 2 wants 1 (down)
  // Before: v1 distance 1, v2 distance 1, total 2
  // After swap: v1 at 2 wants 2 (distance 0), v2 at 1 wants 1 (distance 0), total 0
  // This actually improves! Let me construct a case that doesn't improve.

  // v1 at 1 wants 3 (distance 2), v2 at 2 wants 3 (distance 1)
  // Wait, that's both moving up.

  // Let's do: v1 at 1 wants 0 (down, distance 1), v2 at 2 wants 3 (up, distance 1), total 2
  // After swap: v1 at 2 wants 0 (distance 2), v2 at 1 wants 3 (distance 2), total 4
  // Swap makes it worse!
  let mut plan = HashMap::new();
  plan.insert(v1, 0);  // v1 wants to go down
  plan.insert(v2, 3);  // v2 wants to go up

  assert!(!xs.should_swap(v1, v2, &plan),
    "Opposite directions but swap increases distance: should NOT swap");
}

#[test] fn test_should_swap_vd_staying() {
  // When vd is staying (not in plan or at target), should allow vu to pass
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);

  for &v in &[v0, v1, v2] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: only v0 wants to move up to 2
  // v1 is not in the plan (staying)
  let mut plan = HashMap::new();
  plan.insert(v0, 2);

  // v0 at 0 wants 2 (moving up), v1 at 1 not in plan (staying)
  assert!(xs.should_swap(v0, v1, &plan),
    "vd staying: should allow vu to pass through");
}

#[test] fn test_should_swap_vu_staying() {
  // When vu is staying but vd is moving, should allow swap
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);
  let v2 = VID::var(2);

  for &v in &[v0, v1, v2] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Plan: only v1 wants to move down to 0
  // v0 is not in the plan (staying)
  let mut plan = HashMap::new();
  plan.insert(v1, 0);

  // v0 at 0 not in plan (staying), v1 at 1 wants 0 (moving down)
  assert!(xs.should_swap(v0, v1, &plan),
    "vu staying, vd moving: should allow swap");
}

#[test] fn test_should_swap_both_staying() {
  // When both are staying (neither in plan), directions are both 0
  // This hits the "same direction" check but with dir=0
  let mut xs = VhlScaffold::new();
  let v0 = VID::var(0);
  let v1 = VID::var(1);

  for &v in &[v0, v1] {
    xs.push(v);
    xs.add(v, nid::I, nid::O, true);
  }

  // Empty plan - both staying
  let plan = HashMap::new();

  // Both at their "target" (current position), dir_vu = 0, dir_vd = 0
  // The code checks dir_vd == 0 first and returns true
  assert!(xs.should_swap(v0, v1, &plan),
    "Both staying: should allow (vd==0 case triggers first)");
}

// -- bex#30: repeated VIDs in subst -------------------------------------------
#[cfg(test)]
mod test_bex30_repeated_vids {
  use std::collections::HashSet;
  use crate::{Base, ast::ASTBase, bdd::BddBase, nid::NID, vid::VID,
              swap::SwapSolver, solve::{solve, SubSolver}, ops::{self, Ops}};

  fn mask_set(v:HashSet<usize>)->Vec<usize> { let mut r:Vec<usize> = v.into_iter().collect(); r.sort(); r }

  /// Solutions (as bit masks over x0..x_{nvars-1}) that the swap solver finds for an AST.
  fn swap_sols(ast:&ASTBase, top:NID, nvars:usize)->Vec<usize> {
    let mut ss = SwapSolver::new();
    let r = solve(&mut ss, ast.raw_ast(), top).n;
    mask_set(ss.get_all(r, nvars).iter().map(|s| s.as_usize()).collect()) }

  /// Same, using the reference BDD solver.
  fn bdd_sols(ast:&ASTBase, top:NID, nvars:usize)->Vec<usize> {
    let mut b = BddBase::new();
    let r = solve(&mut b, ast.raw_ast(), top).n;
    mask_set(b.solution_set(r, nvars).iter().map(|s| s.as_usize()).collect()) }

  /// Solve with the swap solver and compare against both the BDD solver and brute force.
  fn check(ast:&ASTBase, top:NID, nvars:usize, f:impl Fn(&[bool])->bool) {
    let want:Vec<usize> = (0..(1usize<<nvars)).filter(|&m| {
      let bits:Vec<bool> = (0..nvars).map(|i| (m>>i)&1 == 1).collect();
      f(&bits) }).collect();
    assert_eq!(bdd_sols(ast, top, nvars), want, "reference BDD solver disagrees with brute force");
    assert_eq!(swap_sols(ast, top, nvars), want, "swap solver disagrees with brute force"); }

  fn vars(ast:&mut ASTBase, n:u32)->Vec<NID> { (0..n).map(|i| ast.var(VID::var(i))).collect() }

  #[test] fn test_ite_then_else_negated() { // ite(x, y, !y) == (x == y)
    let mut a = ASTBase::empty(); let v = vars(&mut a, 2);
    let t = a.ite(v[0], v[1], !v[1]);
    check(&a, t, 2, |b| b[0] == b[1]); }

  #[test] fn test_ite_then_negated_else() { // ite(x, !y, y) == (x != y)
    let mut a = ASTBase::empty(); let v = vars(&mut a, 2);
    let t = a.ite(v[0], !v[1], v[1]);
    check(&a, t, 2, |b| b[0] != b[1]); }

  #[test] fn test_ite_negated_condition_repeated_branches() {
    let mut a = ASTBase::empty(); let v = vars(&mut a, 2);
    let t = a.ite(!v[1], v[0], !v[0]); // !y ? x : !x
    check(&a, t, 2, |b| if !b[1] { b[0] } else { !b[0] }); }

  #[test] fn test_ite_condition_repeated_in_branch_negated() {
    let mut a = ASTBase::empty(); let v = vars(&mut a, 2);
    let t = a.ite(v[0], v[1], !v[0]); // x ? y : !x
    check(&a, t, 2, |b| b[0] || b[1]);          // simplifies to x | y
    let t = a.ite(v[0], !v[0], v[1]); // x ? !x : y
    check(&a, t, 2, |b| !b[0] && b[1]);         // simplifies to !x & y
  }

  #[test] fn test_repeated_virtual_vid() {
    // w = x & z ; top = ite(w, y, !w). AST simplification rewrites this to w | y,
    // so this checks agreement with the BDD solver on a shared virtual node.
    let mut a = ASTBase::empty(); let v = vars(&mut a, 3);
    let w = a.and(v[0], v[2]);
    let t = a.ite(w, v[1], !w);
    check(&a, t, 3, |b| (b[0] && b[2]) || b[1]); // simplifies to w | y
  }

  #[test] fn test_repeated_virtual_vid_both_negated_and_shared() {
    // w = x | y; u = ite(w, z, !w); top = u & ite(y, !w, w). Check swap against the BDD solver.
    let mut a = ASTBase::empty(); let v = vars(&mut a, 3);
    let (x,y,z) = (v[0], v[1], v[2]);
    let w = a.or(x, y);
    let u = a.ite(w, z, !w);
    let q = a.ite(y, !w, w);
    let t = a.and(u, q);
    assert_eq!(swap_sols(&a, t, 3), bdd_sols(&a, t, 3)); }

  /// Substituting a repeated-VID definition that collapses to a constant, inside a
  /// larger context: v1 = v0 & x2, v0 = x0 ^ !x0 (= 1) and v0 = x0 ^ x0 (= 0).
  fn nested_const_sols(xor_rhs_negated:bool)->Vec<usize> {
    let mut ss = SwapSolver::new();
    let (v0, v1) = (VID::vir(0), VID::vir(1));
    let ctx = ss.init(v1);
    let ctx = ss.subst(ctx, v1, &Ops::RPN(vec![NID::from_vid(v0), xv(2), ops::AND.to_nid()]));
    let rhs = if xor_rhs_negated { !xv(0) } else { xv(0) };
    let r = ss.subst(ctx, v0, &Ops::RPN(vec![xv(0), rhs, ops::XOR.to_nid()]));
    (0..8usize).filter(|&m| {
      let bits:Vec<bool> = (0..3).map(|i| (m>>i)&1 == 1).collect();
      eval_dst(&ss, r, &bits) }).collect() }

  #[test] fn test_nested_constant_from_repeats() {
    assert_eq!(nested_const_sols(true), set(3, |b| b[2]));   // v0 = 1, so v1 = x2
    assert_eq!(nested_const_sols(false), set(3, |_| false)); // v0 = 0, so v1 = 0
  }

  /// Substitute a repeated-VID definition inside a larger context:
  /// v1 = v0 & ctx, then v0 = rpn. Returns the satisfying assignments of v1.
  fn nested_sols(ctx:NID, rpn:Vec<NID>, nvars:usize)->Vec<usize> {
    let mut ss = SwapSolver::new();
    let (v0, v1) = (VID::vir(0), VID::vir(1));
    let top = ss.init(v1);
    let top = ss.subst(top, v1, &Ops::RPN(vec![NID::from_vid(v0), ctx, ops::AND.to_nid()]));
    let r = ss.subst(top, v0, &Ops::RPN(rpn));
    (0..(1usize<<nvars)).filter(|&m| {
      let bits:Vec<bool> = (0..nvars).map(|i| (m>>i)&1 == 1).collect();
      eval_dst(&ss, r, &bits) }).collect() }

  /// Repeats can collapse the replacement to a nonconstant function that does
  /// not branch on the top src row. Then tbl(sx) is smaller than tbl(dx), and
  /// sub must cycle the whole replacement table, not repeat its first entry.
  #[test] fn test_nested_nonconstant_collapse() {
    let (maj, ite) = (ops::MAJ.to_nid(), ops::ITE.to_nid());
    // the Codex example: v0 = maj(x0, x0, x1) = x0, so v1 = x0 & x1
    assert_eq!(nested_sols(xv(1), vec![xv(0), xv(0), xv(1), maj], 2), set(2, |b| b[0] && b[1]));
    // same, but the result is the other src var: maj(x0, x1, x1) = x1
    assert_eq!(nested_sols(xv(0), vec![xv(0), xv(1), xv(1), maj], 2), set(2, |b| b[0] && b[1]));
    // negated collapse: maj(x0, !x0, !x1) = !x1, context var in src
    assert_eq!(nested_sols(xv(0), vec![xv(0), !xv(0), !xv(1), maj], 2), set(2, |b| b[0] && !b[1]));
    // ite(x0, x1, x1) = x1, context var outside src
    assert_eq!(nested_sols(xv(2), vec![xv(0), xv(1), xv(1), ite], 3), set(3, |b| b[1] && b[2]));
    // ite(x1, x0, x0) = x0, context var outside src
    assert_eq!(nested_sols(xv(2), vec![xv(1), xv(0), xv(0), ite], 3), set(3, |b| b[0] && b[2]));
    // context var outside src: maj(x0, x1, x1) = x1
    assert_eq!(nested_sols(xv(2), vec![xv(0), xv(1), xv(1), maj], 3), set(3, |b| b[1] && b[2]));
    // no collapse: the full-width path still works in the same context
    assert_eq!(nested_sols(xv(2), vec![xv(0), xv(1), ops::XOR.to_nid()], 3),
      set(3, |b| (b[0] != b[1]) && b[2])); }

  #[test] fn test_three_vars_repeats() {
    let mut a = ASTBase::empty(); let v = vars(&mut a, 3);
    let (x,y,z) = (v[0], v[1], v[2]);
    let p = a.ite(y, z, !z); let q = a.ite(z, !y, y);
    let t = a.ite(x, p, q);
    check(&a, t, 3, |b| if b[0] { b[1] == b[2] } else { b[2] != b[1] }); }

  /// Evaluate a substitution result directly from the scaffold, so constants
  /// and single variables (which get_all does not handle) work too.
  fn eval_dst(ss:&SwapSolver, n:NID, bits:&[bool])->bool {
    if n == crate::I { return true }
    if n == crate::O { return false }
    if n.is_vid() { return bits[n.vid().var_ix()] ^ n.is_inv() }
    let vhl = ss.scaffold().get_vhl(n).expect("node not in scaffold");
    let hi = eval_dst(ss, vhl.hi, bits);
    let lo = eval_dst(ss, vhl.lo, bits);
    if bits[vhl.v.var_ix()] { hi } else { lo } }

  /// Call subst directly with hand-built RPN, bypassing AST simplification,
  /// so every repeat pattern (including identical operands) is exercised.
  /// Returns the satisfying assignments as bit masks.
  fn direct(rpn:Vec<NID>, nvars:usize)->Vec<usize> {
    let mut ss = SwapSolver::new();
    let rv = VID::vir(0);
    let ctx = ss.init(rv);
    let r = ss.subst(ctx, rv, &Ops::RPN(rpn));
    (0..(1usize<<nvars)).filter(|&m| {
      let bits:Vec<bool> = (0..nvars).map(|i| (m>>i)&1 == 1).collect();
      eval_dst(&ss, r, &bits) }).collect() }
  fn xv(i:u32)->NID { NID::from_vid(VID::var(i)) }
  fn set(nvars:usize, f:impl Fn(&[bool])->bool)->Vec<usize> {
    (0..(1usize<<nvars)).filter(|&m| {
      let bits:Vec<bool> = (0..nvars).map(|i| (m>>i)&1 == 1).collect();
      f(&bits) }).collect() }

  #[test] fn test_direct_identical_operands() {
    assert_eq!(direct(vec![xv(0), xv(0), ops::AND.to_nid()], 1), set(1, |b| b[0]));
    assert_eq!(direct(vec![xv(0), xv(0), ops::VEL.to_nid()], 1), set(1, |b| b[0]));
    assert_eq!(direct(vec![xv(0), xv(0), ops::XOR.to_nid()], 1), set(1, |_| false));
    assert_eq!(direct(vec![xv(0), xv(0), ops::EQL.to_nid()], 1), set(1, |_| true));
    assert_eq!(direct(vec![xv(0), !xv(0), ops::AND.to_nid()], 1), set(1, |_| false));
    assert_eq!(direct(vec![xv(0), !xv(0), ops::VEL.to_nid()], 1), set(1, |_| true));
    assert_eq!(direct(vec![!xv(0), !xv(0), ops::AND.to_nid()], 1), set(1, |b| !b[0]));
    assert_eq!(direct(vec![!xv(0), xv(0), ops::XOR.to_nid()], 1), set(1, |_| true)); }

  #[test] fn test_direct_ite_repeats() {
    let ite = ops::ITE.to_nid();
    // ite(x, x, x) == x
    assert_eq!(direct(vec![xv(0), xv(0), xv(0), ite], 1), set(1, |b| b[0]));
    // ite(x, y, x) == x & y
    assert_eq!(direct(vec![xv(0), xv(1), xv(0), ite], 2), set(2, |b| b[0] && b[1]));
    // ite(x, y, y) == y
    assert_eq!(direct(vec![xv(0), xv(1), xv(1), ite], 2), set(2, |b| b[1]));
    // ite(x, y, !y) == (x == y)
    assert_eq!(direct(vec![xv(0), xv(1), !xv(1), ite], 2), set(2, |b| b[0] == b[1]));
    // the first occurrence decides the row; later repeats (negated or not) map back to it.
    // ite(y, x, !y) == y ? x : !y
    assert_eq!(direct(vec![xv(1), xv(0), !xv(1), ite], 2), set(2, |b| if b[1] { b[0] } else { !b[1] }));
    // ite(!y, x, y) == !y ? x : y
    assert_eq!(direct(vec![!xv(1), xv(0), xv(1), ite], 2), set(2, |b| if !b[1] { b[0] } else { b[1] }));
    // ite(!x, !x, x) == !x ? !x : x == true
    assert_eq!(direct(vec![!xv(0), !xv(0), xv(0), ite], 1), set(1, |_| true)); }

  #[test] fn test_direct_maj_repeats() {
    let maj = ops::MAJ.to_nid();
    assert_eq!(direct(vec![xv(0), xv(0), xv(1), maj], 2), set(2, |b| b[0]));
    assert_eq!(direct(vec![xv(0), xv(1), xv(0), maj], 2), set(2, |b| b[0]));
    assert_eq!(direct(vec![xv(0), xv(1), xv(1), maj], 2), set(2, |b| b[1]));
    assert_eq!(direct(vec![xv(0), !xv(0), xv(1), maj], 2), set(2, |b| b[1]));
    assert_eq!(direct(vec![xv(0), xv(0), xv(0), maj], 1), set(1, |b| b[0]));
    assert_eq!(direct(vec![xv(0), !xv(0), !xv(0), maj], 1), set(1, |b| !b[0]));
    // maj(!y, x, y) == x  (the two y operands cancel)
    assert_eq!(direct(vec![!xv(1), xv(0), xv(1), maj], 2), set(2, |b| b[0])); }

  #[test] fn test_direct_no_repeats_unchanged() {
    assert_eq!(direct(vec![xv(0), xv(1), ops::AND.to_nid()], 2), set(2, |b| b[0] && b[1]));
    assert_eq!(direct(vec![xv(1), xv(0), NID::fun(2, ops::sig::LT).to_nid()], 2), set(2, |b| !b[1] && b[0]));
    assert_eq!(direct(vec![xv(2), xv(0), xv(1), ops::ITE.to_nid()], 3),
      set(3, |b| if b[2] { b[0] } else { b[1] }));
    assert_eq!(direct(vec![xv(0), xv(1), !xv(2), ops::ITE.to_nid()], 3),
      set(3, |b| if b[0] { b[1] } else { !b[2] })); }

  #[test] fn test_dedup_fun_tbl_identity_mapping() {
    use super::dedup_fun_tbl;
    let t = super::fun_tbl(ops::ITE.to_nid());
    assert_eq!(dedup_fun_tbl(&t, &[0,1,2], 3), t);
    // reversed rows: entry m reads bits (slot) -> reversed index
    let rev = dedup_fun_tbl(&t, &[2,1,0], 3);
    for m in 0..8usize {
      let j = ((m>>2)&1) | (((m>>1)&1)<<1) | ((m&1)<<2);
      assert_eq!(rev[m], t[j]); } }
}
