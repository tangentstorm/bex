//! Swap Solver
//!
//! This solver attempts to optimize the BDD concept for substitution solving.
//! It adjusts the input variable ordering by swapping adjacent inputs until the
//! one to be replaced next is at the top of the BDD. The actual replacement work
//! at each step then only involves the top three rows.
//!
//! ## Design: Index-based Node IDs
//!
//! In a regular NID, the branch variable is embedded directly in the ID for easy
//! comparisons. The working assumption is always that the variable refers to
//! the level of the tree, and that the levels are numbered in ascending order.
//!
//! In contrast, the swap solver works by shuffling the levels so that the next
//! substitution happens at the top, where there are only a small number of nodes.
//!
//! When two adjacent levels are swapped, nodes on the old top level that refer to
//! the old bottom level are rewritten as nodes on the new top level. But nodes on
//! the old top level that do not refer to the bottom level remain on the old top
//! (new bottom) level. So some of the nodes with the old top branch variable change
//! their variable, and some do not.
//!
//! NIDs are designed to optimize cases where comparing branch variables are important
//! and so the variable is encoded directly in the reference to avoid frequent lookups.
//! For the swap solver, however, this encoding would force us to rewrite the nids in
//! every layer above each swap, and references held outside the base would quickly
//! fall out of sync.
//!
//! So instead, the swap solver uses index-only NIDs via `NID::ixn()`. These are
//! simple indices into an array with no variable information embedded. If we want to
//! know the branch variable for such a node, we simply look it up by index in a
//! central vector (the `VhlScaffold`).
//!
//! We could use pointers instead of array indices, but using simple flat indices
//! into an array of Vhls allows this representation to persist on disk.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
type FxHashMap<K, V> = HashMap<K, V, fxhash::FxBuildHasher>;
use crate::base::GraphViz;
use crate::vid::{VID, NOV, TOP};
use crate::{solve::SubSolver, reg::Reg, nid::NID, ops::Ops};
use crate::swarm::{Swarm,Worker,QID,SwarmCmd,WID};
use crate::{nid, BddBase, Fun};
use crate::vhl::{Vhl, HiLo};

#[cfg(test)]
fn vhl_is_var(vhl:&Vhl)->bool {
  vhl.v.is_var() && vhl.hi == nid::I && vhl.lo == nid::O
}

/// Helper for `copy_to_bdd`/`copy_to_bdd_keep_vids`: looks up a scaffold
/// child nid in the XID→BDD map, honoring inversion. Scaffold node ids
/// are stored uninverted but `Vhl::hi` may carry an inversion flag.
fn lookup_branch(map: &HashMap<NID, NID>, child: NID, ctx: &str) -> NID {
  // Constants, NidFun truth-table nodes, and pure VID literals (with
  // no internal index) pass through — they're leaves with no scaffold
  // entry. vid_idx NIDs (is_vid() but idx > 0) are internal BddBase
  // nodes that MUST be in the map.
  if child.is_const() || child.is_fun() { return child; }
  if child.is_vid() && child.raw().idx() == 0 { return child; }
  let raw = child.raw();
  let base = *map.get(&raw).unwrap_or_else(|| panic!("missing branch during {}: child={:?}", ctx, child));
  if child.is_inv() { !base } else { base }
}

/// Dummy value to stick into vhls[0]
const VHL_O:Vhl = Vhl{ v: NOV, hi:nid::O, lo:nid::O };

/// Dummy value to use when allocating a new node
const VHL_NEW:Vhl = Vhl{ v: VID::top(), hi:nid::O, lo:nid::O };

/// index + refcount
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
pub struct IxRc { ix:NID, irc: usize, erc: usize }
impl IxRc {
  fn rc(&self)->usize { self.irc + self.erc }
  fn add(&mut self, count:i64) { self.irc = (self.irc as i64 + count) as usize; }
  pub fn ix(&self)->NID { self.ix }
  pub fn irc(&self)->usize { self.irc }
  pub fn erc(&self)->usize { self.erc }}

/**
We need to map:

  ix -> Vhl   (so we can look up info about the node)
  Vhl -> ix   (so we can avoid creating duplicates)
  v -> [ix]    (so we can quickly locate all nodes associated with a variable, and change them)

  these last two can and should be combined into v -> {HiLo -> IxRc0}
  because we want to frequently swap out whole rows of variables.
  we'll call this VhlRow
*/
#[derive(Clone, Debug)]
struct VhlRow { hm: FxHashMap<HiLo, IxRc> }
impl VhlRow {
  fn new()->Self {VhlRow{ hm: FxHashMap::default() }}
  /// build a reverse index, mapping of nids to hilo pairs
  fn xid_map(&self)->FxHashMap<NID,HiLo> { self.hm.iter().map(|(hl,ixrc)|(ixrc.ix,*hl)).collect() }}

/// The scaffold itself contains the master list of records (vhls) and the per-row index
#[derive(Clone)]
pub struct VhlScaffold {
  vids: Vec<VID>,
  vhls: Vec<Vhl>,
  rows: FxHashMap<VID, VhlRow>,
  /// tracks whether all workers have completed their work
  complete: FxHashMap<VID,WID>,
  /// tracks rows that are locked during the distributed regroup() operation
  locked: HashSet<VID>,
  /// tracks refcount changes that are pending for locked rows ("deferred refcount delta")
  drcd: FxHashMap<VID,FxHashMap<NID, i64>> }

// snapshot used for debugging
thread_local! { static SNAPSHOT : RefCell<VhlScaffold> = RefCell::new(VhlScaffold::new()) }

impl VhlScaffold {
  pub fn new()->Self { VhlScaffold{
    vids:vec![], vhls:vec![VHL_O], rows: FxHashMap::default(), locked:HashSet::new(), drcd:FxHashMap::default(), complete:FxHashMap::default() } }

  pub fn dump(&self, msg:&str) {
    println!("@dump: {}", msg);
    println!("${:?}", self.vids);
    println!("locks: {:?}", self.locked);
    let max = {
      let mut max0 = self.vhls.len();
      for (i, &x) in self.vhls.iter().enumerate().rev() {
        if x.v != NOV { max0 = i+1; break }}
      max0};
    for (i, &x) in self.vhls.iter().enumerate().rev() {
      if i >= max { continue } // hide empty rows at the end
      let rcs = if x.v == NOV || x.v == TOP { "-".to_string() }
      else if self.locked.contains(&x.v) { "[locked]".to_string() } // can't get rc for locked rows
      else {
        let ixrc = self.rows[&x.v].hm.get(&x.hilo()).unwrap();
        assert_eq!(ixrc.ix.idx(), i);
        format!("(i:{} e:{})",ixrc.irc, ixrc.erc) };
      println!("^{:03}: {} {:?} {:?} {}", i, x.v, x.hi, x.lo, rcs)}
    println!("@/dump");}


  /// validate that this scaffold is well formed. (disabled unless cfg(test))
  #[cfg(not(test))]
  pub fn validate(&self, _msg:&str) {}

  /// validate that this scaffold is well formed. (disabled unless cfg(test))
  #[cfg(test)]
  pub fn validate(&self, msg:&str) {
    if let Err(e) = self.is_valid() {
      println!("==== ERROR: VALIDATION FAILED. ====");
      SNAPSHOT.with(|s| s.borrow().dump("{ last valid snapshot }"));
      println!("===================================");
      println!("error: {}",e);
      self.dump(msg);
      panic!("{}", e)}
    else { SNAPSHOT.with(|s| *s.borrow_mut() = self.clone())}}

  #[cfg(test)]
  fn is_valid(&self)->std::result::Result<(), String> {

    // vids must be unique:
    let mut vids:HashMap<VID, i64> = self.vids.iter().cloned().enumerate().map(|(i,v)|(v,i as i64)).collect();
    if vids.len()!=self.vids.len() { return Err(format!("duplicate vid(s) in list: {:?}", self.vids))}
    if vids.len()!=self.rows.len()+self.locked.len() { return Err("vids and rows should have the same len()".to_string()) }
    vids.insert(NOV, -1);

    let mut rc: HashMap<NID, usize> = HashMap::new();
    let mut seen : HashMap<Vhl,usize> = HashMap::new();
    // validate the rows:
    for (i, &x) in self.vhls.iter().enumerate() {
      // NOV indicates gc'd row, TOP is for allocated with alloc() or alloc_one()
      if x.v != NOV && x.v != TOP {

        // the vid should be in the scaffold, or cleared out to indicate a blank row.
        if !vids.contains_key(&x.v) { return Err(format!("invalid v for vhls[{}]: {}", i, x.v))}
        // the lo branch should not be inverted.
        if x.lo.is_inv() {return Err(format!("found inverted lo branch in vhls[{}]: {:?}", i, x))}

        // the lo branch should be different from the hi branch
        if x.lo==x.hi { return Err(format!("unmerged branches in vhl[{}]: {:?}", i, x)) }

        let hi = self.get(x.hi.raw()).expect("hi branch points nowhere");
        let lo = self.get(x.lo.raw()).expect("lo branch points nowhere");

        if !self.locked.contains(&x.v) {
          if hi.v == NOV && x.hi.raw() != nid::O { return Err(format!("hi branch to garbage-collected node {:?} @vhl[{}]", x.hi, i))}
          if lo.v == NOV && x.lo.raw() != nid::O { return Err(format!("lo branch to garbage-collected node {:?} @vhl[{}]", x.lo, i))}}

        // the hi and lo branches should point "downward"
        if vids[&lo.v] >= vids[&x.v] { return Err(format!("upward lo branch @vhl[{}]: {:?}", i, x))}
        if vids[&hi.v] >= vids[&x.v] { return Err(format!("upward hi branch @vhl[{}]: {:?}", i, x))};

        // there should be no duplicate entries.
        if let Some(j) = seen.get(&x) { return Err(format!("vhl[{}] is a duplicate of vhl[{}]: {:?}", i, j, x)) }
        else { seen.insert(x, i); }

        // there should be a hashmap entry pointing back to the item (but we can only check for unlocked rows):
        if !self.locked.contains(&x.v) {
          if let Some(ixrc) = self.rows[&x.v].hm.get(&HiLo::new(x.hi, x.lo)) {
            let ix = ixrc.ix.idx();
            if ix!=i {return Err(format!("hashmap stored wrong index ({:?}) for vhl[{}]: {:?} ", ixrc.ix, i, x))}}
          else { return Err(format!("no hashmap reference to vhl[{}]: {:?}", i, x)) }}

        // update ref counts
        *rc.entry(x.hi.raw()).or_insert(0)+=1;
        *rc.entry(x.lo.raw()).or_insert(0)+=1; }}

      // if we are running this in the middle of a regroup(), we may have deferred refcounts.
      let mut drcd : HashMap::<NID,i64> = HashMap::new();
      self.drcd.iter().for_each(|(_, hm)| {
        for (nid, drc) in hm {
          *drcd.entry(nid.raw()).or_insert(0) += drc; }});

      // check internal refcounts vs the ones we just calculated
      for (_v, row) in self.rows.iter() {
        for (_hl, ixrc) in row.hm.iter() {
          let xrc = *rc.get(&ixrc.ix.raw()).unwrap_or(&0) as i64;
          let drc = *drcd.get(&ixrc.ix.raw()).unwrap_or(&0);
          // *subtract* drc from expected count because those changes haven't happened yet.
          let expect = (xrc - drc) as usize;
          if ixrc.irc != expect {
            return Err(format!("refcount was wrong for nid: {:?} (expected {}-{}={}, got {})",
               ixrc.ix, xrc, drc, expect, ixrc.irc)) }}}
      Ok(())}

  pub fn get_ixrc(&self, n:NID)->Option<&IxRc> {
    let Vhl{ v, hi, lo } = self.vhls[n.idx()];
    self.rows[&v].hm.get(&HiLo::new(hi, lo)) }
  pub fn del_node(&mut self, n:NID) {
    let Vhl{ v, hi, lo } = self.vhls[n.idx()];
    self.add_ref_ix_or_defer(hi, -1);
    self.add_ref_ix_or_defer(lo, -1);
    self.vhls[n.idx()] = VHL_O;
    self.rows.get_mut(&v).unwrap().hm.remove(&HiLo::new(hi, lo)); }
  pub fn get_refcount(&self, n:NID)->Option<usize> { self.get_ixrc(n).map(|ixrc| ixrc.irc) }
  pub fn ixrcs_on_row(&self, v:VID)->HashSet<&IxRc> { self.rows[&v].hm.values().collect() }
  pub fn nids_on_row(&self, v:VID)->HashSet<NID> { self.rows[&v].hm.values().map(|ixrc| ixrc.ix).collect() }

  /// return the index (height) of the given variable within the scaffold (if it exists)
  fn vix(&self, v:VID)->Option<usize> { self.vids.iter().position(|&x| x == v) }

  /// Some(top vid), or None if empty
  pub fn top_vid(&self)->Option<VID> { let len = self.vids.len(); if len>0 { Some(self.vids[len-1]) } else { None }}

  /// Number of distinct vids currently present in the scaffold.
  pub fn num_vids(&self)->usize { self.vids.len() }

  /// Immutable view of the scaffold's vid list, from bottom to top. The
  /// last element is the current top of the scaffold.
  pub fn vids(&self)->&[VID] { &self.vids }

  /// Total number of (vid, hi, lo) nodes across every row in the scaffold.
  /// This counts stale rc==0 nodes too; for a tighter measurement you'd
  /// have to walk from a specific root.
  pub fn num_nodes(&self)->usize {
    self.rows.values().map(|r| r.hm.len()).sum()
  }

  /// Is the scaffold in a mid-regroup state? If true, callers should not
  /// attempt to serialize it — refcount deltas are held in `drcd` and the
  /// next valid snapshot point is after the regroup finishes.
  pub fn is_mid_regroup(&self)->bool { !self.locked.is_empty() }

  /// Iterate over every allocated node in the scaffold in scaffold-row
  /// order (bottom to top). Each item is `(ix, vhl, irc, erc)` where
  /// `ix` is the slot inside `vhls` (so `NID::ixn(ix)` refers to the
  /// node), and `irc` / `erc` are the internal and external refcounts.
  /// Skips the sentinel slot 0 and any garbage-collected rows. Panics if
  /// the scaffold is mid-regroup.
  pub fn iter_nodes(&self)->Vec<(usize, Vhl, usize, usize)> {
    assert!(
      !self.is_mid_regroup(),
      "iter_nodes called on a mid-regroup scaffold: locked={:?}",
      self.locked);
    let mut out: Vec<(usize, Vhl, usize, usize)> = Vec::new();
    for (ri, rv) in self.vids.iter().enumerate() {
      let Some(row) = self.rows.get(rv) else { continue };
      for (hl, ixrc) in row.hm.iter() {
        let ix = ixrc.ix.idx();
        let vhl = Vhl{ v:*rv, hi: hl.hi, lo: hl.lo };
        let _ = ri; // row order is implicit in vid order; we ship rows in vid order
        out.push((ix, vhl, ixrc.irc, ixrc.erc));
      }
    }
    // order by scaffold index so downstream consumers can reconstruct
    // vhls[] by ix position directly.
    out.sort_by_key(|(ix, _, _, _)| *ix);
    out
  }

  /// Rebuild a `VhlScaffold` from raw data: a bottom-to-top vid list
  /// plus node tuples `(ix, vhl, irc, erc)` where `ix` is the slot
  /// inside `vhls` and refcounts are stored verbatim (no recursive
  /// propagation). Used by the SQL snapshot loader.
  ///
  /// This does not validate the input; the caller is responsible for
  /// ensuring refcounts are consistent. For a stricter mode, run
  /// `validate` on the result in tests.
  pub fn from_raw(vids: Vec<VID>, nodes: &[(usize, Vhl, usize, usize)]) -> Self {
    let mut sc = VhlScaffold::new();
    for v in vids { sc.push(v); }
    // Size `vhls` to hold every stored ix, filling unused slots with the
    // VHL_O sentinel so `get(ixn(k))` returns None for unallocated nodes.
    let max_ix = nodes.iter().map(|(ix, _, _, _)| *ix).max().unwrap_or(0);
    while sc.vhls.len() <= max_ix { sc.vhls.push(VHL_O); }
    for &(ix, vhl, irc, erc) in nodes {
      assert!(ix > 0, "slot 0 is reserved for VHL_O sentinel");
      sc.vhls[ix] = vhl;
      let row = sc.rows.entry(vhl.v).or_insert_with(VhlRow::new);
      row.hm.insert(vhl.hilo(), IxRc{ ix: NID::ixn(ix), irc, erc });
    }
    sc
  }

  /// return the vid immediately above v in the scaffold, or None
  /// if v is top vid. Panics if v is not in the scaffold.
  fn vid_above(&self, v:VID)->Option<VID> {
    if let Some(x) = self.vix(v) { self.vids.get(x+1).cloned() }
    else { panic!("vid_above(v:{}): v not in the scaffold.", v) }}

  /// add a new vid to the top of the stack. return its position.
  pub fn push(&mut self, v:VID)->usize {
    if self.vix(v).is_some() { panic!("pushed variable that was already in the scaffold: {:?}", v) }
    let ix = self.vids.len();
    self.vids.push(v);
    self.rows.insert(v, VhlRow::new());
    ix }

  // /// drop top var v (double check that it's actually on top)
  // fn drop(&mut self, v:VID) {
  //   if *self.vids.last().expect("can't drop from empty scaffold") == v {
  //     self.vids.pop();
  //     self.rows.remove(&v); }
  //   else { panic!("can't pop {} because it's not on top ({:?})", v, self.vids) }}

  /// allocate a new node in the scaffold, returning its index.
  /// if track=true, add an external reference to the node.
  pub fn add(&mut self, v:VID, hi:NID, lo:NID, track:bool)->NID {
    let erc = if track { 1 } else { 0 };
    self.add_ref(Vhl{ v, hi, lo }, 0, erc) }

  /// add a reference to the given Vhl, inserting it into the row if necessary.
  /// returns the nid representing this vhl triple.
  fn add_ref(&mut self, hl0:Vhl, irc:usize, erc:usize)->NID {
    let inv = hl0.lo.is_inv();
    let vhl = if inv { !hl0 } else { hl0 };
    if vhl == VHL_O { return if inv { nid::I } else { nid::O }}
    debug_assert_ne!(vhl.hi, vhl.lo, "hi and lo should be different"); // to trigger traceback
    let hl = vhl.hilo();
    let row = self.rows.entry(vhl.v).or_insert_with(VhlRow::new);
    let ixrc =
      if let Some(mut x) = row.hm.remove(&hl) { x.irc += irc; x.erc += erc; x }
      else { // entry was vacant:
        let alloc = self.alloc_one();
        self.vhls[alloc] = vhl;
        // Recursively increment children's internal refcounts.
        // Skip literals, constants, and NidFun (truth table) nodes —
        // they don't have entries in the scaffold's vhls table.
        if let Some(hi) = self.get(vhl.hi) { self.add_ref(hi,1,0); }
        if let Some(lo) = self.get(vhl.lo) { self.add_ref(lo,1,0); }
        IxRc{ ix:NID::ixn(alloc), irc, erc }};
      // !! is there a way to just use row here, and still have &mut self for the new entry code?
      self.rows.get_mut(&vhl.v).unwrap().hm.insert(hl, ixrc);
      let res = ixrc.ix;
      if inv { !res } else { res }}

  fn add_iref_ix(&mut self, ix:NID, dirc:i64) { self.add_refs_ix(ix, dirc, 0) }
  pub fn add_eref_ix(&mut self, ix:NID, derc:i64) { self.add_refs_ix(ix, 0, derc) }

  fn add_refs_ix(&mut self, ix:NID, dirc:i64, derc:i64) {
    if ix.is_lit() { return }
    if ix.idx() >= self.vhls.len() { return }
    let vhl = self.vhls[ix.idx()];
    if let Some(row) = self.rows.get_mut(&vhl.v) {
      if let Some(ixrc) = row.hm.get_mut(&vhl.hilo()) {
        if dirc < 0 && (dirc + ixrc.irc as i64 ) < 0 { panic!("dirc would result in negative refcount")}
        else { ixrc.irc = (ixrc.irc as i64 + dirc) as usize; }
        if derc < 0 && (derc + ixrc.erc as i64 ) < 0 { panic!("derc would result in negative refcount")}
        else { ixrc.erc = (ixrc.erc as i64 + derc) as usize; }}
      else { panic!("add_ref_ix warning: entry not found for {:?}", vhl) }}
    else if ix == nid::O { return } // ignore refs to nid::O/nid::I for now
    else { panic!("add_ref_ix warning: row not found for {:?}", vhl.v); }}

  /// fetch the Vhl for the given nid (if we know it)
  fn get(&self, n:NID)->Option<Vhl> {
    self.vhls.get(n.idx()).map(|&y| if n.is_inv() { !y } else { y }) }

  /// Public wrapper over [`get`] for external walkers that need to
  /// traverse scaffold structure one node at a time. Returns a `Vhl`
  /// with hi/lo NIDs pointing at the scaffold's own index space, or
  /// `None` if the NID isn't allocated here.
  pub fn get_vhl(&self, n:NID)->Option<Vhl> { self.get(n) }

  /// follow the hi or lo branch of n
  fn follow(&self, n:NID, which:bool)->NID {
    let vhl = self.get(n).unwrap();
    if which { vhl.hi } else { vhl.lo }}

  fn branch_var(&self, n:NID)->VID { self.get(n).unwrap().v }

  /// produce the fully expanded "truth table" for a bdd
  /// down to the given row, by building rows of the corresponding
  /// binary tree. nids in the result will either be constants,
  /// branch on the limit var, or branch on some variable below it.
  fn tbl(&mut self, top:NID, limit:Option<VID>)->Vec<NID> {
    let mut xs = vec![top];
    let z = if let Some(lim) = limit {
      self.vix(lim).expect("limit var isn't in scaffold") as i64}
      else {-1};
    let mut v = self.get(top).expect("top wasn't in the scaffold").v;
    let mut i = self.vix(v).unwrap() as i64;
    // i is index of top var (from NID), z of limit var, so i should be above z.
    // if i < z it just means top is lower than limit, so return vec![top]
    while i > z {                     // copy-and-expand for each row down to limit
      v = self.vids[i as usize];
      let tmp = xs; xs = vec![];
      for x in tmp {
        let vhl = self.get(x).unwrap();
        if vhl.v == v { xs.push(vhl.lo); xs.push(vhl.hi); }
        else { xs.push(x); xs.push(x); }}
      i-=1}
    xs}

  fn tbl_nids(&mut self, top:NID, limit:Option<VID>)->Vec<NID> {
    self.tbl(top, limit) }

  /// Given a truth table, construct the corresponding bdd
  /// Starts at the lowest row variable unless base is given.
  fn untbl(&mut self, xs: Vec<NID>, base:Option<VID>)->NID {
    let mut v = base.unwrap_or(self.vids[0]);
    assert!(xs.len().is_power_of_two(), "untbl: xs len must be 2^x. len: {} {:?}", xs.len(), xs);
    let mut nids = xs;
    loop {
      nids = nids.chunks(2).map(|lh:&[NID]| {
        let (lo, hi) = (lh[0], lh[1]);
        if lo == hi { lo }
        else { self.add_ref(Vhl{ v, hi, lo }, 0, 0)} }).collect();
      if nids.len() == 1 { break }
      v = self.vid_above(v).expect("not enough vars in scaffold to untbl!"); }
    nids[0]}

  /// allocate a single slot, returning its index
  // TODO: cache the empty slots so this doesn't take O(n) time.
  fn alloc_one(&mut self)->usize {
    for (j,vhl) in self.vhls.iter_mut().enumerate().skip(1) {
      if vhl.v == NOV { *vhl = VHL_NEW; return j }}
    self.vhls.push(VHL_NEW); self.vhls.len()-1}

  /// allocate free slots, returning their indices
  fn alloc(&mut self, count:usize)->Vec<usize> {
    let mut i = count; let mut res = vec![];
    if count == 0 { return res }
    // reclaim garbage collected slots.
    for (j,vhl) in self.vhls.iter_mut().enumerate().skip(1) {
      if vhl.v == NOV {
        *vhl = VHL_NEW;
        res.push(j);
        i-= 1;  if i == 0 { break; }}}
    // create new slots if there weren't enough reclaimed ones.
    // note that we give these nodes a fake variable distinct from NOV,
    // so that we don't allocate the same slot when running regroup()
    // across multiple threads
    while i > 0 {
      let x = self.vhls.len();
      self.vhls.push(VHL_NEW);
      res.push(x);
      i-=1 }
    res }

  /// swap vu's row up by one level in the scaffold.
  /// This is a much simpler form of the logic used by regroup().
  /// If you are doing more than one swap, you should call regroup() instead,
  /// because it will take advantage of multiple cores to perform all the swaps in parallel.
  pub fn swap(&mut self, vu:VID) {
    #[cfg(test)] { self.validate(&format!("swap({}) in {:?}.", vu, self.vids)); }
    let uix = self.vix(vu).expect("requested vid was not in the scaffold.");
    if uix+1 == self.vids.len() { println!("warning: attempt to lift top vid {}", vu); return }
    let vd = self.vids[uix+1]; // start: u is 1 level below d
    self.vids.swap(uix+1, uix);

    //  row d:   d ____                u        u ____
    //           :     \                        :     \
    //  row u:   u __    u __      =>  d   =>   d __    d __
    //           :   \    :  \                  :   \    :   \
    //           oo   oi  io  ii                oo   io  oi   ii
    let ru = self.rows.remove(&vu).unwrap();
    let rd = self.rows.remove(&vd).unwrap();
    let mut worker = SwapWorker::new(WID::default());
    worker.set_ru(vu, ru).set_rd(vd, rd).find_movers();
    let needed = worker.recycle();
    let xids = self.alloc(needed);

    // self.locked.insert(vu); self.locked.insert(vd);
    // self.dump("before reclaim_nodes");
    // self.locked.remove(&vu); self.locked.remove(&vd);

    // TWO-PHASE COMMIT: first commit all new/moved nodes to vhls,
    // then apply refcount changes, and ONLY THEN reclaim deleted
    // nodes. The old code reclaimed first, which allowed alloc_one
    // to reuse a slot whose occupant was still referenced as a
    // child by a not-yet-committed new node.
    let del_indices = std::mem::take(&mut worker.dels);
    let dels = del_indices.len();

    // Phase 1: commit new and moved node entries to vhls.
    let (dnew, wipnid) = worker.dnew_mods(xids); let dnews=dnew.len();
    for (ix, hi, lo) in dnew {
      debug_assert!(hi.is_const() || hi.is_ixn(), "hi should be ixn NID: {:?}", hi);
      debug_assert!(lo.is_const() || lo.is_ixn(), "lo should be ixn NID: {:?}", lo);
      self.vhls[ix] = Vhl{ v: vd, hi, lo } }
    let unew = worker.umov_mods(wipnid); let unews=unew.len();
    for (ix, hi, lo) in unew {
      debug_assert!(hi.is_const() || hi.is_ixn(), "hi should be ixn NID: {:?}", hi);
      debug_assert!(lo.is_const() || lo.is_ixn(), "lo should be ixn NID: {:?}", lo);
      self.vhls[ix] = Vhl{ v: vu, hi, lo } }

    // Phase 2: commit refcount changes (all vhls entries are valid).
    for (xid, dc) in worker.refs.iter() { self.add_iref_ix(*xid, *dc); }

    // Phase 3: reclaim deleted slots (safe — no live node references them).
    self.reclaim_swapped_nodes(del_indices);

    // finally, put the rows back where we found them:
    self.rows.insert(vu, worker.ru);
    self.rows.insert(vd, worker.rd);

    let counts:Vec<usize> = self.vids.iter().map(|v| self.rows[v].hm.len()).collect();
    println!("%swapped: vu:{:?} vd:{:?}", vu, vd);
    println!("%stats: dnews:{} unews:{} dels:{}", dnews, unews, dels);
    println!("%vids: {:?}", self.vids);
    println!("%counts: {:?}", counts);
    #[cfg(test)] { self.validate(format!("after swapping vu:{:?} and vd:{:?}.",vu,vd).as_str()); }
    // Causal-profiler progress point: one row-swap completed.
    crate::coz_progress!("row-swap"); }

  /// Reclaim the records for a list of garbage collected nodes.
  /// note: this should ONLY be called from swap() or regroup() because
  /// it doesn't change refcounts (since those functions handle the refcounting)
  // TODO: add to some kind of linked list so they're easier to find.
  fn reclaim_swapped_nodes(&mut self, indices:Vec<usize>) { for ix in indices { self.vhls[ix] = VHL_O }}

  /// Remove all nodes from the top rows of the scaffold, down to and including row v.
  /// (the rows themselves remain in place).
  fn clear_top_rows(&mut self, rv:VID) {
    assert!(self.locked.is_empty(), "refcounting would break if .locked is true here");
    let mut ix = self.vids.len()-1;
    loop {
      // we're working a row at a time from the top down.
      let v = self.vids[ix];
      for nid in self.nids_on_row(v) { self.del_node(nid); }
      if v == rv { break } else { ix -= 1 } }}

  /// v: the vid to remove
  fn remove_empty_row(&mut self, v:VID) {
    let ix = self.vix(v).expect("can't remove a row that doesn't exist.");
    assert!(self.rows[&v].hm.is_empty(), "can't remove a non-empty row!");
    self.vids.remove(ix);
    self.rows.remove(&v);}

  /// Copy the scaffold to a BddBase and translate a list of XIDs to NIDs.
  pub fn copy_to_bdd(&self, bdd: &mut BddBase, nids: &[NID]) -> Vec<NID> {
    let mut map: HashMap<NID, NID> = HashMap::new();
    map.insert(nid::O, nid::O);
    map.insert(nid::I, nid::I);
    // Copy each row over, from bottom to top...
    for (i, &rv) in self.vids.iter().enumerate() {
      let bv = NID::from_vid(VID::var(i as u32));
      for (x, ixrc) in self.rows[&rv].hm.iter() {
        if ixrc.rc() > 0 || Some(rv) == self.top_vid() {
          let hilo = *x;
          let hi = lookup_branch(&map, hilo.hi, "copy_to_bdd");
          let lo = lookup_branch(&map, hilo.lo, "copy_to_bdd");
          let nid = bdd.ite(bv, hi, lo);
          map.insert(ixrc.ix, nid);
        }
      }
    }
    nids.iter().map(|&nid| lookup_branch(&map, nid, "copy_to_bdd")).collect()}

  /// Like [`copy_to_bdd`] but preserves each node's **original VID** instead
  /// of remapping scaffold row `i` to `VID::var(i)`. Use this when the
  /// resulting BDD must share a variable namespace with other BDDs (e.g.
  /// when ANDing BDDs from multiple scaffolds in the same `BddBase`).
  pub fn copy_to_bdd_keep_vids(&self, bdd: &mut BddBase, nids: &[NID]) -> Vec<NID> {
    let mut map: HashMap<NID, NID> = HashMap::new();
    map.insert(nid::O, nid::O);
    map.insert(nid::I, nid::I);
    for &rv in self.vids.iter() {
      let bv = NID::from_vid(rv);
      for (x, ixrc) in self.rows[&rv].hm.iter() {
        if ixrc.rc() > 0 || Some(rv) == self.top_vid() {
          let hilo = *x;
          let hi = lookup_branch(&map, hilo.hi, "copy_to_bdd_keep_vids");
          let lo = lookup_branch(&map, hilo.lo, "copy_to_bdd_keep_vids");
          let nid = bdd.ite(bv, hi, lo);
          map.insert(ixrc.ix, nid);
        }
      }
    }
    nids.iter().map(|&nid| lookup_branch(&map, nid, "copy_to_bdd_keep_vids")).collect()
  }

}


fn plan_regroup(vids:&[VID], groups:&[HashSet<VID>])->HashMap<VID,usize> {
  // vids are arranged from bottom to top
  let mut plan = HashMap::new();

  // if only one group, there's nothing to do:
  if groups.len() == 1 && groups[0].len() == vids.len() { return plan }

  // TODO: check for complete partition (set(vids)==set(U/groups)
  let mut sum = 0; for x in groups.iter() { sum+= x.len() }
  assert_eq!(vids.len(), sum, "vids and groups had different total size");

  // map each variable to its group number:
  let mut dest:HashMap<VID,usize> = HashMap::new();
  for (i, g) in groups.iter().enumerate() {
    for &v in g { dest.insert(v, i); }}

  // start position of each group:
  let mut start:Vec<usize> = groups.iter().scan(0, |a,x| {
    *a+=x.len(); Some(*a)}).collect();
  start.insert(0, 0);
  start.pop();

  // downward-moving cursor for each group (starts at last position)
  let mut curs:Vec<usize> = groups.iter().scan(0, |a,x|{
    *a+=x.len(); Some(*a)}).collect();

  let mut saw_misplaced = false;
  for (i,v) in vids.iter().enumerate().rev() {
    let g = dest[v]; // which group does it go to?
    // we never schedule a move for group 0. others just move past them.
    if g == 0 { if i>=start[1] { saw_misplaced = true }}
    // once we see a misplaced item, we have to track everything below it, so that
    // items that start in place *stay* in place as the swaps happen.
    else {
      curs[g]-=1;
      if saw_misplaced || i<start[g] {
        plan.insert(*v, curs[g]);
        saw_misplaced=true }}
    //println!("i: {} v: {} g:{}, saw_misplaced: {}, curs:{:?}, plan:{:?}" , i, v, g, saw_misplaced, curs, plan);
  }
  plan
}

// functions for performing the distributed regroup()
impl VhlScaffold {

  fn plan_regroup(&self, groups:&[HashSet<VID>])->HashMap<VID,usize> {
    plan_regroup(&self.vids, groups) }

  fn take_row(&mut self, v:&VID)->Option<VhlRow> {
    if self.locked.contains(v) { None }
    else { self.locked.insert(*v); self.rows.remove(v) }}

  /// Check if vu should be allowed to swap past vd.
  /// Allows same-direction swaps when they improve relative ordering
  /// toward targets (fixes deadlocks in full reversals — bex#22).
  pub(crate) fn should_swap(&self, vu: VID, vd: VID, plan: &HashMap<VID, usize>) -> bool {
    let current_vu = self.vix(vu).unwrap();
    let current_vd = self.vix(vd).unwrap();

    // Get targets (use current position as target if not in plan)
    let target_vu = *plan.get(&vu).unwrap_or(&current_vu);
    let target_vd = *plan.get(&vd).unwrap_or(&current_vd);

    // Determine directions: positive = up, negative = down, 0 = stay
    let dir_vu = (target_vu as i64 - current_vu as i64).signum();
    let dir_vd = (target_vd as i64 - current_vd as i64).signum();

    // Both moving in the same non-zero direction. For UPWARD movers,
    // allow the swap if vu needs to end up above vd — otherwise they
    // deadlock when adjacent (bex#22). For DOWNWARD movers, swapping
    // moves vu UP which is always the wrong direction, so never swap.
    if dir_vu == dir_vd && dir_vu != 0 {
      if dir_vu > 0 && target_vu > target_vd {
        return true; // vu needs to end up above vd — let it pass
      }
      return false;
    }

    // If vd is staying, always allow vu to pass
    if dir_vd == 0 {
      return true;
    }

    // If vu is staying but vd is moving, allow swap
    if dir_vu == 0 {
      return true;
    }

    // Both moving in opposite directions - check if total distance improves
    let dist_before = (current_vu as i64 - target_vu as i64).abs()
                    + (current_vd as i64 - target_vd as i64).abs();
    let dist_after = (current_vd as i64 - target_vu as i64).abs()
                   + (current_vu as i64 - target_vd as i64).abs();

    dist_after < dist_before
  }

  fn next_regroup_task(&mut self, plan:&HashMap<VID,usize>)->(VID, Vec<Q>) {
    let mut res = vec![];
    // Collect vids to avoid borrow issues
    let vids: Vec<VID> = self.vids.iter().rev().cloned().collect();
    // find a variable to move that isn't locked yet:
    for vu in vids {
      if self.locked.contains(&vu) { continue }
      if let Some(&dst) = plan.get(&vu) {
        let current = self.vix(vu).unwrap();
        if current == dst { continue }
        // Only assign work to variables that need to move UP
        if current >= dst { continue }
        // we lock all the moving variables so they never cross each other
        if let Some(ru) = self.take_row(&vu) {
          res.push(Q::Init{vu, ru});
          if let Some(vd) = self.vid_above(vu) {
            // Check if we should swap using Grok's algorithm
            if !self.should_swap(vu, vd, plan) {
              // Can't swap yet - return just Init, alarm will be set
              return (vu, res);
            }
            // schedule swap immediately if we can. (otherwise regroup() sets an alarm)
            if let Some(rd) = self.take_row(&vd) {
              res.push(Q::Step{vd, rd});
            }
            // If we can't take rd, alarm will be set by caller
          }
          return (vu, res) }
        else { // we couldn't take row u. it's probably being swapped
          continue;
        }}}
    // Return a sentinel indicating no more work available
    (NOV, vec![])
  }

  /// arrange row order to match the given groups.
  /// the groups are given in bottom-up order (so groups[0] is on bottom), and should
  /// completely partition the scaffold vids.
  pub fn regroup(&mut self, groups:Vec<HashSet<VID>>) {
    assert!(self.locked.is_empty());
    self.complete = FxHashMap::default();
    self.drcd = FxHashMap::default();
    self.validate("before regroup()");
    // (var, ix) pairs, where plan is to lift var to row ix
    let plan = self.plan_regroup(&groups);
    if plan.is_empty() { return }

    // Count only variables that need to move UP (current < target)
    // These are the ones that will get workers
    let upward_movers: usize = plan.iter()
      .filter(|(&vid, &target)| {
        self.vix(vid).map(|current| current < target).unwrap_or(false)
      })
      .count();

    if upward_movers == 0 { return }

    let mut swarm: Swarm<Q,R,SwapWorker> = Swarm::new_with_threads(upward_movers);
    let mut alarm: HashMap<VID,WID> = HashMap::new();
    let _:Option<()> = swarm.run(|wid,qid,r|->SwarmCmd<Q,()> {
      match qid {
        QID::INIT => { // assign next task to the worker
          let (vu, mut work) = self.next_regroup_task(&plan);
          if vu == NOV { SwarmCmd::Pass }
          else { match work.len() {
            1 => {
              if let Some(vd) = self.vid_above(vu) {
                alarm.insert(vd, wid);
              }
              SwarmCmd::Send(work.pop().unwrap())
            },
            2 => SwarmCmd::Batch(work.into_iter().map(move |q| (wid, q)).collect()),
            // TODO: assign extra workers to swaps with more nodes?
            // this also happens when we spawn a new thread to work on a formerly completed vid that got displaced
            _ => SwarmCmd::Pass }}}, // we have more threads than variables to swap.
        QID::STEP(_) => {
          if r.is_none() { return SwarmCmd::Pass } // TODO: this wasn't supposed to happen, but then Batch[Init]
          match r.unwrap() {

            R::DRcD{vu} => {
              SwarmCmd::Send(Q::DRcD(self.drcd.remove(&vu).unwrap_or_default())) },

            // recycle or allocate xids:
            R::Alloc{needed}  => {
              SwarmCmd::Send(Q::Xids(self.alloc(needed))) },

            // complete one swap in the move:
            R::PutRD{vu, vd, rd, dnew, umov, dels, refs} => {
              self.swarm_put_rd(&plan, &mut alarm, wid, vu, vd, rd, dnew, umov, dels, refs) },

            // finish the move for this vid
            R::PutRU{vu, ru} => {
              debug_assert!(plan.contains_key(&vu), "got back vu:{:?} that wasn't in the plan", vu);
              debug_assert!(self.locked.contains(&vu), "vu:{} wasn't locked!", vu);
              self.locked.remove(&vu);
              self.rows.insert(vu, ru);
              self.apply_drcd(&vu);
              self.complete.insert(vu, wid);

              if self.complete.len() == upward_movers {
                debug_assert!(alarm.is_empty(), "last worker died but we still have alarms: {:?}", alarm);
                SwarmCmd::Return(()) }
              else { SwarmCmd::Pass }}}},

        QID::DONE => { SwarmCmd::Pass }}});

        debug_assert!(self.locked.is_empty());

        // Drain any deferred refcount changes that may have been left behind
        // by the parallel run (e.g. a refcount delta that got re-deferred onto
        // a row the swarm later couldn't finish moving). In the happy path
        // this is a no-op because apply_drcd is already called as each vid
        // unlocks. Since self.locked is empty now, any stragglers can be
        // applied directly.
        let dangling_drcd: Vec<VID> = self.drcd.keys().cloned().collect();
        for v in dangling_drcd { self.apply_drcd(&v); }

        // If the parallel swarm couldn't finish the reordering — e.g. because
        // `should_swap` blocked every pairing the planner could assign — fall
        // back to a sequential bubble-sort via swap(). This is slower but
        // guaranteed to terminate, and keeps `arrange_vids` from wedging the
        // next substitution with a bogus `sg` partition. See issues #12, #22.
        let plan2 = self.plan_regroup(&groups);
        if !plan2.is_empty() {
          println!("note: parallel regroup left {} moves unfinished; \
                    completing sequentially (see issue #22). remaining: {:?}",
                   plan2.len(), plan2);
          self.regroup_finish_sequential(&groups);
          debug_assert!(self.plan_regroup(&groups).is_empty(),
            "sequential regroup fallback did not complete"); }
        self.validate("after regroup()"); }

  /// Sequential fallback used when the parallel regroup swarm can't finish.
  /// Picks a concrete target ordering consistent with `groups` (preserving
  /// the current relative order of vars within each group), then bubble-sorts
  /// via `swap()` until `self.vids` matches that target.
  fn regroup_finish_sequential(&mut self, groups: &[HashSet<VID>]) {
    // Build target ordering bottom-to-top: for each group, append the vids
    // from self.vids that belong to it (preserving their current order).
    let mut target: Vec<VID> = Vec::with_capacity(self.vids.len());
    for g in groups {
      for v in self.vids.iter() {
        if g.contains(v) { target.push(*v); }}}
    assert_eq!(target.len(), self.vids.len(),
      "groups don't fully partition vids in sequential regroup fallback");

    // Selection-sort: for each position i from bottom to top, ensure the var
    // at position i is target[i]. swap(v) lifts v one row up, so to move
    // `goal` *down* we repeatedly lift the var immediately below it.
    for i in 0..target.len() {
      let goal = target[i];
      loop {
        let goal_pos = self.vix(goal)
          .expect("target vid vanished during sequential regroup");
        if goal_pos <= i { break; }
        let below = self.vids[goal_pos - 1];
        self.swap(below); }}}


  // like add_ref_ix but defers if row is locked.
  fn add_ref_ix_or_defer(&mut self, nid:NID, drc:i64) {
    if drc != 0 {
      let v = self.vhls[nid.idx()].v;
      if self.locked.contains(&v) {
        //println!("row {} was locked so deferring nid:{:?} drc:{} ({:?})", v, nid, drc, self.vhls[nid.idx()]);
        *self.drcd.entry(v).or_default().entry(nid).or_default()+=drc; }
      else { self.add_iref_ix(nid, drc); }}}

  /// apply deferred refcount delta (call whenever a row gets unlocked)
  fn apply_drcd(&mut self, v:&VID) {
    if let Some(drcd) = self.drcd.remove(v) {
      // if xvhl.v changed again (due to umov), we may need to defer again (since new row may be locked)
      for (&nid, &drc) in drcd.iter() { self.add_ref_ix_or_defer(nid, drc)} }}

  /// called whenever a worker returns a downward-moving row to the scaffold
  #[allow(clippy::too_many_arguments)]
  fn swarm_put_rd(&mut self, plan:&HashMap<VID,usize>, alarm:&mut HashMap<VID,WID>,
    wid:WID, vu:VID, vd:VID, rd:VhlRow, dnew:Vec<Mod>, umov:Vec<Mod>, dels:Vec<usize>, refs:FxHashMap<NID,i64>
  )->SwarmCmd<Q,()> {
    // replace and unlock the downward-moving row:
    debug_assert_eq!(vd, self.vid_above(vu).unwrap(), "row d isn't the row that was above row u!?!");
    self.rows.insert(vd, rd);

    // TWO-PHASE COMMIT (same fix as swap()): commit vhls updates
    // first, apply refcounts, THEN reclaim. Prevents alloc_one from
    // reusing a slot whose occupant is still a live child reference.
    for (ix, hi, lo) in dnew {
      let hi_ix = if hi.is_const() { hi } else { NID::ixn(hi.idx()).inv_if(hi.is_inv()) };
      let lo_ix = if lo.is_const() { lo } else { NID::ixn(lo.idx()).inv_if(lo.is_inv()) };
      self.vhls[ix] = Vhl{ v: vd, hi: hi_ix, lo: lo_ix } }
    for (ix, hi, lo) in umov {
      let hi_ix = if hi.is_const() { hi } else { NID::ixn(hi.idx()).inv_if(hi.is_inv()) };
      let lo_ix = if lo.is_const() { lo } else { NID::ixn(lo.idx()).inv_if(lo.is_inv()) };
      self.vhls[ix] = Vhl{ v: vu, hi: hi_ix, lo: lo_ix } }
    for (nid, drc) in refs.iter() { self.add_ref_ix_or_defer(*nid, *drc) }
    self.reclaim_swapped_nodes(dels);

    debug_assert!(self.locked.contains(&vd), "vd:{} wasn't locked!??", vd);
    self.locked.remove(&vd);

    self.apply_drcd(&vd);

    // swap the two entries in .vids
    let old_uix = self.vix(vu).unwrap();
    let new_uix = old_uix + 1;
    self.vids.swap(old_uix, new_uix);

    // Causal-profiler progress point: one parallel row-swap committed.
    crate::coz_progress!("row-swap");

    //println!("\x1b[36mswapped vu:{} -> vd:{} => {:?}\x1b[0m", vu, vd, self.vids);
    //self.validate(format!("after swapping vd:{:?} with vu:{:?}", vd, vu).as_str());

    let mut work:Vec<(WID, Q)> = vec![];

    // tell anyone waiting on rd that they can resume work
    debug_assert!(!alarm.contains_key(&vd), "alarm should never be placed on a downward-moving row.");
    if let Some(w2) = alarm.remove(&vu) {
      // println!("\x1b[35mTRIGGERED ALARM ON vu:{}, sending vd:{}\x1b[0m", vu, vd);
      // wake the sleeping worker right behind us:
      let rd = self.take_row(&vd).unwrap();
      work.push((w2, Q::Step{vd, rd})); }

    // vids within the same group will never swap with each other, but vids from different groups may.
    // if vu just moved into vd's planned spot, it means vd's move was already complete, and we just displaced it.
    // However, its worker is already dead (so we need a new one), and the row above is locked until we finish
    // the next move for vu (so we set an alarm rather than spawning a new thread)
    else if plan.contains_key(&vd) && self.complete.contains_key(&vd) {
      // println!("RE-SPAWNING WORKER FOR DISPLACED VID: {}", vd);
      let w = self.complete.remove(&vd).unwrap();
      work.push((w, Q::Init{ vu:vd, ru: self.take_row(&vd).unwrap() }));
      // the alarm goes on the upward-moving row
      alarm.insert(vu, w); }

    // Check if vu still needs to move up
    let current_pos = self.vix(vu).unwrap();
    let needs_to_move = plan.get(&vu).map(|&target| current_pos < target).unwrap_or(false);

    if !needs_to_move {
      work.push((wid, Q::Stop));
    } else {
      // Continue moving - start or schedule the next swap
      if let Some(vd) = self.vid_above(vu) {
        if let Some(rd) = self.take_row(&vd) {
          work.push((wid, Q::Step{vd, rd}));
        } else {
          alarm.insert(vd, wid);
        }
      } else {
        // At top but not at target - shouldn't happen
        work.push((wid, Q::Stop));
      }
    }

    SwarmCmd::Batch(work) }}


// -- message types for swarm -------------------------------------------

type Mod = (usize,NID,NID);

#[derive(Debug, Clone)]
enum Q {
  Init{ vu:VID, ru: VhlRow },
  Step{ vd:VID, rd: VhlRow },
  Stop,
  DRcD( FxHashMap<NID,i64> ),
  Xids( Vec<usize> )}

#[derive(Debug)]
enum R {
  DRcD{ vu:VID },
  Alloc{ needed:usize },
  PutRD{ vu:VID, vd:VID, rd: VhlRow, dnew:Vec<Mod>, umov:Vec<Mod>, dels:Vec<usize>, refs:FxHashMap<NID, i64> },
  PutRU{ vu:VID, ru: VhlRow }}

// -- graphviz ----------------------------------------------------------

impl GraphViz for VhlScaffold {
  fn write_dot(&self, _:NID, wr: &mut dyn std::fmt::Write) {
    // TODO: show only the given nid, instead of the whole scaffold
    // assert_eq!(o, NID::o(), "can't visualize individual nids yet. pass O for now");
    macro_rules! w { ($x:expr $(,$xs:expr)*) => { writeln!(wr, $x $(,$xs)*).unwrap() }}
    w!("digraph Vhl {{");
    w!("subgraph head {{ h1[shape=plaintext; label=\"Vhl\"] }}");
    w!("  {{rank=same XO XI}}");
    w!("  XO[label=⊥; shape=square];");
    w!("  XI[label=⊤; shape=square];");
    w!("node[shape=circle];");
    for ev in self.vids.iter().rev() {
      let row = &self.rows[ev];
      if !row.hm.is_empty() {
        write!(wr, "{{rank=same").unwrap();
        for ixrc in row.hm.values() { write!(wr, " \"{:?}\"", ixrc.ix).unwrap() }
        w!("}}") }
      for (hl,ixrc) in row.hm.iter() {
        w!("  \"{:?}\"[label=\"{}\"];", ixrc.ix, ev);  // draw the node itself
        let arrow = |n:NID| if n.is_lit() || !n.is_inv() { "normal" } else { "odot" };
        let sink = |n:NID| if n.is_lit() { n } else { NID::raw(n) };
        let (hi, lo) = (hl.hi, hl.lo);
        w!("edge[style=solid, arrowhead={}];", arrow(hi));
        w!("  \"{:?}\"->\"{:?}\";", ixrc.ix, sink(hi));
        w!("edge[style=dashed, arrowhead={}];", arrow(lo));
        w!("  \"{:?}\"->\"{:?}\";", ixrc.ix, sink(lo)); }}
    w!("}}"); }}


// ---- swap worker -----------------------------------------------------

// helpers to track which new nodes are to be created.
// i am doing this because i don't want to refer to self -- partially to appease the
// borrow checker immediately, but also because in the future i'd like this to be done
// in a distributed process, which will modify the two rows in place and then send the
// refcount and branch variable changes to a central repo.

/// in the first WIP step, we either work with existing nids
/// and hilo pairs that may or may not already exist.
#[derive(Debug, Clone, Copy)]
enum XWIP0 { Xid(NID), HL(NID,NID) }

/// in the second wip step, the hilo pairs are all resolved to existing
/// nids or mapped to a new one
#[derive(Debug, Clone, Copy)]
enum XWIP1 { Xid(NID), New(i64) }

// 0: swap the rows. (lift row u above row d)
//    u was independent before, so we leave it alone except for gc.
//    (but we might wind up using it later, so we do the gc step last.)
// 1: for each node n in row d:
//    - if n.rc=0, delete from hashmap and yield    | Delete(n.nid)
//    - if either leg points to row u:
//        decref the old node(s) on row u
//        add new node(s) on w with rc=1            | Create()   { or incref if duplicates? }
//          incref the hi/lo nodes.
//        move n to row u, copying n.rc, and yield  | Update(n.nid, v,h,l)
//    - else, leave n alone.
// 2: for n in row u:
//    if n.rc==0, Del(n.nid) and DecRef(n.hi, n.lo)


#[derive(PartialEq, Debug)]
enum Row { U, D }

struct SwapWorker {
  // worker id
  wid: WID,
  /// the upward-moving variable (only used for tracing)
  vu:VID,
  /// the downward-moving variable (only used for tracing)
  vd:VID,
  /// row u is the row that moves upward.
  ru:VhlRow,
  /// row d is the row that moves downward.
  rd:VhlRow,
  /// external reference counts to change
  refs: FxHashMap<NID, i64>,
  /// track any nodes we've deleted (so scaffold can recycle them)
  dels: Vec<usize>,
  /// indices we've recycled ourselves
  mods: Vec<usize>,
  // reverse map for row u (so we can see if a branch from d points to row u)
  ru_map:FxHashMap<NID,HiLo>,
  // reverse map for row d (to detect when we need a new ref from a umov to an existing node on row d)
  rd_map:FxHashMap<NID,HiLo>,
  /// wip for nodes moving to row u.
  umov: Vec<(IxRc,XWIP1,XWIP1)>,
  // next (fake/tmp) xid to assign
  next:i64,
  /// new parent nodes to create on row d
  dnew: FxHashMap<(NID,NID), IxRc> }

impl Worker<Q,R> for SwapWorker {

  fn new(wid:WID)->SwapWorker {
    SwapWorker{ wid, next:0,
      vu:VID::nov(), ru:VhlRow::new(), ru_map:FxHashMap::default(),
      vd:VID::nov(), rd:VhlRow::new(), rd_map:FxHashMap::default(),
      refs:FxHashMap::default(), dels:vec![], mods:vec![], umov:vec![], dnew:FxHashMap::default() }}

  fn get_wid(&self)->WID { self.wid }

  fn work_step(&mut self, _qid:&QID, q:Q)->Option<R> {
    match q {
      Q::Init{vu, ru} => {
        self.set_ru(vu, ru);
        None },
      Q::Step{vd, rd} => {
        self.ru_map = self.ru.xid_map();
        self.reset_state().set_rd(vd, rd).find_movers();
        Some(R::DRcD{ vu:self.vu }) }
      Q::DRcD(rcds) => {
        for (xid, drc) in rcds {
          let hl = self.ru_map[&xid];
          self.ru.hm.get_mut(&hl).unwrap().add(drc); }
        Some(R::Alloc{needed: self.recycle()})},
      Q::Xids(xids) => {
        // println!("vu:{} vd:{} xids: {:?}", self.vu, self.vd, xids);
        let (dnew, wipxid) = self.dnew_mods(xids);
        let umov = self.umov_mods(wipxid);
        // now return the newly swapped row:
        let rd = std::mem::replace(&mut self.rd, VhlRow::new());
        let refs = std::mem::take(&mut self.refs);
        let dels = std::mem::take(&mut self.dels);
        Some(R::PutRD{ vu:self.vu, vd:self.vd, rd, dnew, umov, dels, refs })},
      Q::Stop => {
        let ru = std::mem::replace(&mut self.ru, VhlRow::new());
        Some(R::PutRU{ vu:self.vu, ru }) }}}}

impl SwapWorker {

  fn reset_state(&mut self)->&mut Self {
    // self.refs = HashMap::new();
    // self.dels = vec![]; - don't replace this because we call gc(row::U) in set_ru (before we call this).
    self.umov = vec![];
    self.dnew = FxHashMap::default();
    self.next = 0;
    self }

  /// set .rd and rebuild .rd_map. We garbage collect row d immediately so that we don't
  /// add things to umov that don't need to be there. (otherwise, we'd delete them in the
  /// recycle step but then add them back even though they're not referenced.)
  fn set_rd(&mut self, vd:VID, rd:VhlRow)->&mut Self {
    self.vd = vd; self.rd_map = rd.xid_map(); self.rd = rd; self.gc(Row::D); self }

  /// set .ru and rebuild .ru_map. We don't garbage collect row U because ... why?
  fn set_ru(&mut self, vu:VID, ru:VhlRow)->&mut Self {
    self.vu = vu; self.ru_map = ru.xid_map(); self.ru = ru; self.gc(Row::U); self }

  /// garbage collect nodes on one of the rows:
  fn gc(&mut self, which:Row) {
    let mut dels = vec![];
    let mut refs: FxHashMap::<NID, i64> = FxHashMap::default();
    let row = match which { Row::U => &mut self.ru, Row::D => &mut self.rd };
    row.hm.retain(|hl, ixrc| {
      if ixrc.rc() == 0 {
        *refs.entry(hl.hi.raw()).or_insert(0)-=1;
        *refs.entry(hl.lo.raw()).or_insert(0)-=1;
        dels.push(ixrc.ix.idx());
        false }
      else { true }});
    match which { Row::U => self.ru_map = self.ru.xid_map(), Row::D => self.rd_map = self.rd.xid_map() }
    self.dels.extend(dels);
    for (x, dc) in refs { self.xref(x, dc); }}

  /// record a refcount change to an external node
  fn xref(&mut self, x:NID, dc:i64)->NID {
    if x.is_lit() { x }
    else { if let Some(key) = self.ru_map.get(&x.raw()) { self.ru.hm.get_mut(key).unwrap().add(dc); }
      else if let Some(key) = self.rd_map.get(&x.raw()) { self.rd.hm.get_mut(key).unwrap().add(dc); }
      else { *self.refs.entry(x.raw()).or_insert(0)+=dc }; x }}

  /// given the rows from swap(), find all the nodes from row d that need
  /// to move to row u. (that is, rows that have a reference to row u).
  /// rv is mutable here because we will decrease the refcount as we find
  /// each reference, and rw is mutable because we may *increase* the refcount.
  fn gather_umovs(&mut self)->Vec<(HiLo, XWIP0, XWIP0)> {
    // moving a node from row d-> row u modifies the old node in place, so no new xid is used.
    // (we know it's not already on row u because before the lift, row u could not refer to row d)
    // at least one of the node's children will be replaced by a new node on row d. proof:
    //     general pattern of 3rd level rewrite is   abcd ->  acbd
    //     we can consolidate one side of the swap: abac -> aabc (so we get v?a:w?b:c)
    //     but we can't consolidate both:  abab -> abba, because abab can't appear in a bdd.
    //     no other pattern would result in consolidating both sides. (qed)
    // therefore: worst case for growth is every node in row d moves to row u and creates 2 new children.
    // a block of 2*(row d).len ids for this algorithm to assign.
    // so: in the future, if we want to create new nodes with unique ids in a distributed way,
    // we should allocate 2*(row d).len ids for this function to assign to the new nodes.
    // reference counts elsewhere in the graph can change (!!! really? they don't change in this step.),
    // but never drop to 0. if they did, then swapping the rows back would have to create new nodes elsewhere.
    let mut umovs: Vec<(HiLo,XWIP0,XWIP0)> = vec![];
    for dhl in self.rd.hm.clone().keys() {
      // fetch the hi,lo branches, but only when they point to row u
      let uget = |nid:NID|->Option<HiLo> {
        self.ru_map.get(&nid.raw()).cloned().map(|hl|
          if nid.is_inv() { !hl } else { hl })};
      let (hi, lo) = (dhl.hi, dhl.lo);
      let (uhi, ulo) = (uget(hi), uget(lo));
      // if neither points to row u, this node is independent, and there's nothing to do
      if let (None, None) = (uhi, ulo) {}
      else {  // otherwise we move the node to row u and build at least 1 new child on row d
        let (ii, io) = if let Some(x) = uhi { (x.hi, x.lo) } else {(hi, hi)};
        let (oi, oo) = if let Some(x) = ulo { (x.hi, x.lo) } else {(lo, lo)};
        // remove both refs for now, even though we may add one right back:
        self.xref(hi, -1); self.xref(lo, -1);
        umovs.push((*dhl, self.new_ref(ii,oi), self.new_ref(io,oo))); }}
    umovs }

  /// Construct new child nodes on row d, or add new references to external nodes.
  /// Converts the XWIP0::HL entries to XWIP1::NEW.
  fn find_movers(&mut self) {
    // collect the list of nodes on row d that reference row u, and thus have to be moved to row u.
    for (whl, wip_hi, wip_lo) in self.gather_umovs() {
      let hi = self.resolve(wip_hi);
      let lo = self.resolve(wip_lo);
      // the lo branch should never be inverted, since the lo-lo path doesn't change in a swap,
      // and lo branches are always raw in the scaffold.
      // This means we only have to deal with inverted xids the newly-created hi branches.
      if let XWIP1::New(x) = lo { assert!(x >= 0, "unexpected !lo branch");}
      // delete the old node from row d. the newly created nodes don't depend on vid u, and
      // the node to delete does depend on vid u, so there's never a conflict here.
      let ixrc = self.rd.hm.remove(&whl).unwrap();
      // we can't add directly to row u until we resolve the XWIP1::NEW entries,
      // but we can make a list of the work to be done:
      self.umov.push((ixrc, hi, lo)); }}

  fn resolve(&mut self, xw0:XWIP0)->XWIP1 {
    match xw0 {
      // the new_ref() function would have marked it as a NID if it were already in row d.
      XWIP0::Xid(x) => { XWIP1::Xid(self.xref(x,1)) },
      XWIP0::HL(hi0,lo0) => {
        // these are the new children on the w level, so we are creating a new node.
        // but: it's possible that multiple new nodes point to the same place.
        // this pass ensures that all duplicates resolve to the same place.
        // TODO: this isn't really an IxRc since the nid is temporary
        let (hi,lo,inv) = if lo0.is_inv() { (!hi0, !lo0, true) } else { (hi0,lo0,false) };
        let ir = {
          if let Some(mut ixrc) = self.dnew.remove(&(hi,lo)) {
            // Entry::Occupied - we were already going to create this node.
            ixrc.irc += 1; ixrc }
          else { // Entry::Vacant, so build a new node with one reference to it.
            self.xref(hi, 1); self.xref(lo,1);
            let temp_idx = self.next; self.next += 1;
            IxRc { ix: NID::ixn(temp_idx as usize), irc: 1, erc: 0 }}};
        self.dnew.insert((hi,lo), ir);
        XWIP1::New(if inv { !(ir.ix.idx() as i64) } else { ir.ix.idx() as i64 }) }}}

  /// remove garbage from row u. these won't conflict with .unew because we will never
  /// add a *completely* new node on row u - only move existing nodes from row d, and
  /// these will never match existing nodes on row u because at least one leg always
  /// points at var d (and this wasn't possible before the lift). But we may need to delete
  /// nodes because the rc dropped to 0 (when the node was only referenced by row d).
  fn recycle(&mut self)->usize {
    // garbage collect row d FIRST in case it contains the only references to a node on row u
    self.gc(Row::D);
    self.gc(Row::U);

    // remove any ref changes to nodes we've deleted
    for &idx in &self.dels { self.refs.remove(&NID::ixn(idx)); }
    let mut dels = self.dels.clone();
    let mut needed = 0; // in case there are more new nodes than old trash

    // mods reclaims xids from dels that can be recycled
    self.mods = {
      let have = dels.len();
      let need = self.dnew.len();
      if need <= have {
        let tmp = dels.split_off(need);
        let res = dels; dels = tmp;
        res }
      else {
        let res = dels; dels = vec![];
        needed = need-have;
        res }};
    self.dels = dels;
    needed }

  /// add newly created child nodes on row d, and
  /// return the list of changes to make to the master scaffold,
  /// and a vector mapping the wip ix to the final nid
  fn dnew_mods(&mut self, alloc:Vec<usize>)->(Vec<(usize, NID, NID)>, Vec<NID>) {
    self.mods.extend(alloc);
    let indices = std::mem::take(&mut self.mods);
    assert_eq!(indices.len(), self.dnew.len());
    let mut res = vec![];
    let mut wipnid = vec![nid::O; self.dnew.len()];
    for ((hi,lo), ixrc0) in self.dnew.iter() {
      let mut ixrc = *ixrc0; // clone so we maintain the refcount
      debug_assert!(ixrc.irc > 0);
      let wipix = ixrc0.ix.idx();
      ixrc.ix = NID::ixn(indices[wipix]);  // map the temp index -> true index
      wipnid[wipix] = ixrc.ix; // remember for w2x, below.
      assert!(!self.rd.hm.contains_key(&HiLo::new(*hi, *lo)));
      let key = HiLo::new(*hi, *lo);
      self.rd.hm.insert(key, ixrc);  // refcount chages are done so no need for rd_map
      // and now update the master store:
      debug_assert_ne!(hi, lo, "hi=lo when committing wnew");
      res.push((ixrc.ix.idx(), *hi, *lo)); }
    (res, wipnid)}

  /// move the dependent nodes from row d to row u, and
  /// return the list of changes to make to the master scaffold.
  /// wipnid argument is the mapping returned by dnew_mods
  fn umov_mods(&mut self, wipnid:Vec<NID>)->Vec<(usize, NID, NID)> {
    let mut res = vec![];
    let w2n = |wip:&XWIP1| {
      match wip {
        XWIP1::Xid(x) => *x,
        XWIP1::New(x) => { if *x<0 { !wipnid[!*x as usize]  } else { wipnid[*x as usize ]}}}};
    for (ixrc, wip_hi, wip_lo) in self.umov.iter() {
      let (hi, lo) = (w2n(wip_hi), w2n(wip_lo));
      let key = HiLo::new(hi, lo);
      self.ru.hm.insert(key, *ixrc);
      self.ru_map.insert(ixrc.ix, key); // probably redundant.
      res.push((ixrc.ix.idx(), hi, lo)); }
    res}

  /// reference a node on/below row d, or create a node on row d
  fn new_ref(&mut self, h:NID, l:NID)->XWIP0 {
    let (hi, lo, inv) = if l.is_inv() {(!h, !l, true)} else {(h, l, false)};
    // hi == lo only when the match statement passes hi,hi or lo,lo.
    // previously, this triggered a decref, but that was incorrect:
    // we are only ever adding references at this step, and when hi==lo,
    // we simply wind up adding 1 reference instead of 2. (The old nodes on row u
    // might have other parents, so the external nodes can only *gain* references.)
    // (Of course, it can't be the case that swapping twice creates references since
    // this should be a no-op. The "extra" references created by the first swap are
    // balanced we garbage collect extraneous row u nodes on the second swap and
    // decref their children.)
    if hi == lo { return XWIP0::Xid(if inv { !lo } else { lo }); }
    if let Some(ixrc) = self.rd.hm.get(&HiLo::new(hi, lo)) {
      XWIP0::Xid(if inv {!ixrc.ix} else {ixrc.ix}) }
    else if inv { XWIP0::HL(!hi, !lo) } else { XWIP0::HL(hi, lo) }}}

// -- debugger ------------------------------------------------------------

/// A simple RPN debugger to make testing easier.
#[cfg(test)]
struct XSDebug {
  /** scaffold */   xs: VhlScaffold,
  /** vid->char */  vc: HashMap<VID,char>,  // used in fmt for branch vars
  /** char->vid */  cv: HashMap<char,VID>,  // used in run to map iden->vid
  /** data stack */ ds: Vec<NID>}

#[cfg(test)]
impl XSDebug {
  pub fn new(vars:&str)->Self {
    let mut this = XSDebug {
      xs: VhlScaffold::new(), ds: vec![],
      vc:HashMap::new(), cv: HashMap::new() };
    for (i, c) in vars.chars().enumerate() { this.var(i, c) }
    this }
  fn var(&mut self, i:usize, c:char) {
    let v = VID::var(i as u32); self.xs.push(v); self.xs.add_ref(Vhl{v, hi:nid::I, lo:nid::O}, 0, 1);
    self.name_var(v, c); }
  fn vids(&self)->String { self.xs.vids.iter().map(|v| *self.vc.get(v).unwrap()).collect() }
  fn name_var(&mut self, v:VID, c:char) { self.vc.insert(v, c); self.cv.insert(c, v); }
  fn pop(&mut self)->NID { self.ds.pop().expect("stack underflow") }
  fn xid(&mut self, s:&str)->NID { self.run(s); self.pop() }
  fn vid(&self, c:char)->VID { *self.cv.get(&c).unwrap() }
  fn run(&mut self, s:&str)->String {
    for c in s.chars() {
      match c {
        'a'..='z' =>
          if let Some(&v) = self.cv.get(&c) { self.ds.push(self.xs.add_ref(Vhl{v,hi:nid::I,lo:nid::O}, 0, 1)) }
          else { panic!("unknown variable: {}", c)},
        '0' => self.ds.push(nid::O),
        '1' => self.ds.push(nid::I),
        '.' => { self.ds.pop(); },
        '!' => { let x= self.pop(); self.ds.push(!x) },
        ' ' => {}, // no-op
        '#' => { // untbl
          let v = if self.ds.len()&1 == 0 { None } else {
            let x = self.pop();
            let vhl = self.xs.get(x).unwrap();
            if !vhl_is_var(&vhl) { panic!("last item in odd-len stack was not var for #") }
            Some(vhl.v)};
          let x = self.xs.untbl(self.ds.clone(), v);
          self.ds = vec![x]; },
        '?' => { let vx=self.pop(); let hi = self.pop(); let lo = self.pop(); self.ite(vx,hi,lo); },
        _ => panic!("unrecognized character: {}", c)}}
    if let Some(&x) = self.ds.last() { self.fmt(x) } else { "".to_string() }}
  fn ite(&mut self, vx:NID, hi:NID, lo:NID)->NID {
    if let Some(xvhl) = self.xs.get(vx) {
      if !vhl_is_var(&xvhl) { panic!("not a branch var: {} ({:?})", self.fmt(vx), xvhl) }
      assert_ne!(hi, lo, "hi and lo branches must be different");
      let res = self.xs.add_ref(Vhl{v:xvhl.v, hi, lo}, 0, 1); self.ds.push(res); res }
    else { panic!("limit not found for '#': {:?}", vx) }}
  fn fmt(&self, n:NID)->String {
    if n == nid::O { return "0".to_string() }
    if n == nid::I { return "1".to_string() }
    let inv = n.is_inv();
    let raw = n.raw();
    let sign = if inv { "!" } else { "" };
    let xv = self.xs.get(raw).unwrap();
    let vc:char = *self.vc.get(&xv.v).unwrap();
    if vhl_is_var(&xv) { format!("{}{}", vc, sign) }
    else { format!("{}{}{}?{} ", self.fmt(xv.lo), self.fmt(xv.hi), vc, sign) }}}

// ------------------------------------------------------

pub struct SwapSolver {
  /** the result (destination) bdd  */  dst: VhlScaffold,
  /** top node in the destination   */  dx: NID,
  /** the variable we're replacing  */  rv: VID,
  /** the replacement (source) bdd  */  src: VhlScaffold,
  /** top node in the source bdd    */  sx: NID }

impl Default for SwapSolver { fn default() -> Self { Self::new() }}

impl SwapSolver {
  /// constructor
  pub fn new() -> Self {
    let dst = VhlScaffold::new();
    let src = VhlScaffold::new();
    SwapSolver{ dst, dx:nid::O, rv:NOV, src, sx:nid::O }}

  /// Borrow the destination scaffold. Useful for advanced callers that
  /// need to copy this solver's BDD into another base alongside BDDs from
  /// other scaffolds (e.g. `scaffold().copy_to_bdd_keep_vids(...)`).
  pub fn scaffold(&self) -> &VhlScaffold { &self.dst }

  /// Current top node in the destination scaffold.
  pub fn dx(&self) -> NID { self.dx }

  /// The variable most recently substituted (or NOV if none).
  pub fn rv(&self) -> VID { self.rv }

  /// Construct a `SwapSolver` whose destination is an already-built
  /// scaffold with its top node at `dx`. The source scaffold is empty
  /// and `rv` is unset. Used by the SQL snapshot loader to resume a
  /// solver between substitution steps.
  pub fn from_parts(dst: VhlScaffold, dx: NID) -> Self {
    SwapSolver{ dst, dx, rv: NOV, src: VhlScaffold::new(), sx: nid::O }
  }

  /// Arrange the two scaffolds so that their variable orders match.
  ///  1. vids shared between src and dst (set n) are above rv
  ///  2. vids that are only in the dst (set d) are below rv
  ///  3. new vids from src (set s) are directly above rv.
  ///
  /// so from bottom to top: ( d, v, s, n )
  /// (the d vars are not actually copied to the src, but otherwise the
  /// orders should match exactly when we're done.)
  fn arrange_vids(&mut self)->usize {

    type VS = HashSet<VID>;
    let set = |vec:Vec<VID>|->VS { vec.iter().cloned().collect() };
    self.dst.vix(self.rv).expect("rv not found in dst!");
    let v:VS = set(vec![self.rv]);
    let sv:VS = set(self.src.vids.clone());  assert!(!sv.contains(&self.rv));
    let dv:VS = set(self.dst.vids.clone()).difference(&v).cloned().collect();
    let n:VS = dv.intersection(&sv).cloned().collect(); // n = intersection (shared set)
    let s:VS = sv.difference(&n).cloned().collect();    // s = only src
    let d:VS = dv.difference(&n).cloned().collect();    // d = only dst
    self.dst.regroup(vec![d, v, n]);

    // the order of n has to match in both. we'll use the
    // existing order of n from dst because it's probably bigger.
    let vix = self.dst.vix(self.rv).unwrap();
    let mut sg = vec![s.clone()];
    for ni in (vix+1)..self.dst.vids.len() { sg.push(set(vec![self.dst.vids[ni]])) }
    // println!("regrouping src. vids: {:?} groups: {:?}", self.src.vids, sg);
    self.src.regroup(sg); // final order: [s,n]

    // now whatever order the s group wound up in, we can insert
    // them in the dst directly *above* v. final order: [ d,v,s,n ]
    for &si in self.src.vids.iter().rev() {
      if s.contains(&si) {
        self.dst.rows.insert(si, VhlRow::new());
        self.dst.vids.insert(vix+1, si) }}

    // return the row index at the bottom of set s
    vix}

  /// Replace rv with src(sx) in dst(dx)
  fn sub(&mut self)->NID {

    let rvix = self.dst.vix(self.rv);
    if rvix.is_none() { return self.dx } // rv isn't in the scaffold, so do nothing.
    if self.dx == nid::O { panic!("dx is nid::O. this should never happen.")}
    let vhl = self.dst.get(self.dx).unwrap();
    if vhl.v == VID::nov() { panic!("node dx:{:?} appears to have been garbage collected!?!", self.dx)}
    let vvix = self.dst.vix(vhl.v);
    if vvix.is_none() { panic!("got vhl:{:?} for self.dx:{:?} but {:?} is not in dst!?", vhl, self.dx, vhl.v); }

    // add external refs so our root nodes don't get collected
    self.dst.add_eref_ix(self.dx, 1);
    self.src.add_eref_ix(self.sx, 1);

    // 1. permute vars.
    let vix = self.arrange_vids();
    self.dst.validate("before removing top rows");

    // same test again, but after the permute:
    let vhl = self.dst.get(self.dx).unwrap();
    let vvix = self.dst.vix(vhl.v);
    if vvix.is_none() {
      panic!("bad vhl:{:?} for self.dx:{:?} after arrange-vids. how can this happen??", vhl, self.dx); }
    // if the expression doesn't depend on the replacement var, do nothing.
    if rvix.unwrap() > vvix.unwrap() { return self.dx }

    // 2. let q = truth table for src
    //    If the replacement simplified to a constant (e.g. x^x), sx is I/O and
    //    is not a scaffold node, so spell out its one-entry table directly.
    let mut q: Vec<bool> = if self.sx.is_const() { vec![self.sx == nid::I] }
      else { self.src.tbl_nids(self.sx, None).iter().map(|nid| nid.to_bit()).collect() };
    self.src.validate("replacement bdd");

    // 3. let p = (partial) truth table for dst at the row branching on rv.
    //    (each item is either a const or branches on a var equal to or below rv)
    //    It's a table in the sense that it's a fully expanded row in a binary tree,
    //    rather than a compressed bdd.
    let mut p: Vec<NID> = self.dst.tbl(self.dx, Some(self.rv));
    self.dst.validate("after calling tbl");

    // !! tbl() branches from the top var in dx, not the top var in the scaffold.
    //    src may contain vars above branch(dx), so p=tbl(dx) may be smaller than q=tbl(sx).
    //    So: Scale p to the size of q by repeatedly doubling the entries.
    // !! yes, this is a wasteful algorithm but the expectation is that p
    //    and q are quite small: < 2^n items where n = number of vars in
    //    the replacement. I expect n<16, since if n is too much higher than
    //    that, I expect this whole algorithm to break down anyway.

    if p.len() < q.len() { p = p.iter().cycle().take(q.len()).cloned().collect(); }
    // Same in the other direction: tbl() also branches from the top var in sx,
    // not the top row of src. When repeated operands collapse the replacement
    // (to a constant, or to a function that skips the top src rows), q is
    // smaller than p. Both tables use the lowest rows above rv as their low
    // bits, so cycle the whole of q to match p.
    if q.len() < p.len() { q = q.iter().cycle().take(p.len()).cloned().collect(); }

    // 4. let r = the partial truth table for result at row rv.
    let r:Vec<NID> = p.iter().zip(q.iter()).map(|(&pi,&qi)|
      if self.dst.branch_var(pi) == self.rv { self.dst.follow(pi, qi) }
      else { pi }).collect();

    // 5. clear all rows above v in the scaffold, and then delete v
    self.dst.clear_top_rows(self.rv);
    self.dst.remove_empty_row(self.rv);
    self.dst.validate("after removing top rows");

    // 6. rebuild the rows above set d, and return new top node
    if r.len() == 1 { self.dx = r[0]; } // constant replacement of the only row: nothing to rebuild
    else {
      let bv = self.dst.vids[vix]; // whatever the new branch var in that slot is
      self.dx = self.dst.untbl(r, Some(bv)); }

    self.dst.validate("after substitution");

    // 7. return result
    // self.dst.add_eref_ix(self.dx, -1); (except it's already 0 because of the beheading)
    self.dx }} // sub, SwapSolver


/// Rewrite the truth table of a function whose operands repeat some VIDs as
/// the truth table of the same function over its distinct VIDs.
///
/// tbl is the table from fun_tbl: entry j is the function's value when
/// operand i has the value of bit i of j (operand 0 is the least
/// significant bit, and untbl treats it as the bottom row of the scaffold).
/// arg_slot[i] is the row (in src, bottom to top) of the VID that operand
/// i refers to, and nvars is the number of distinct VIDs.
///
/// Entry m of the result is the value of tbl at the index whose bit i
/// is bit arg_slot[i] of m, so every operand reads the value of its own VID.
fn dedup_fun_tbl(tbl:&[NID], arg_slot:&[usize], nvars:usize)->Vec<NID> {
  assert_eq!(tbl.len(), 1 << arg_slot.len());
  (0..(1usize << nvars)).map(|m| {
    let mut j = 0usize;
    for (i, &slot) in arg_slot.iter().enumerate() { j |= ((m >> slot) & 1) << i; }
    tbl[j] }).collect() }

fn fun_tbl(n:NID)->Vec<NID> {
  let f = n.to_fun().unwrap();
  let ar = f.arity();
  let ft = f.tbl();
  let mut tbl = vec![nid::O;(1<<ar) as usize];
  let end = (1<<ar)-1;
  for i in 0..=end { if ft & (1<<i) != 0 { tbl[end-i] = nid::I; }}
  tbl }

impl SubSolver for SwapSolver {

  fn init(&mut self, v: VID)->NID {
    self.dst = VhlScaffold::new(); self.dst.push(v);
    self.rv = v;
    self.dx = self.dst.add_ref(Vhl{ v, hi:nid::I, lo:nid::O}, 0, 1);
    self.dx }

  fn subst(&mut self, ctx: NID, v: VID, ops: &Ops)->NID {
    let Ops::RPN(mut rpn) = ops.norm();
    // println!("@:sub {:>4} -> {:>24} -> {:>20}", format!("{:?}",v), format!("{:?}", ops), format!("{:?}", rpn));

    let f = rpn.pop().unwrap(); // guaranteed by norm() to be a fun-nid

    // so now, src.vids is just the raw input variables (probably virtual ones).
    // norm() removes inversions but does not deduplicate, so the same VID can
    // appear more than once (e.g. ite(x, y, !y) normalizes to operands x, y, y).
    // Each distinct VID gets one row in src; repeated operands are folded into
    // the function's truth table instead (bex#30).
    self.src = VhlScaffold::new();
    let mut arg_slot:Vec<usize> = Vec::with_capacity(rpn.len()); // operand -> src row
    for nid in rpn.iter() {
      assert!(nid.is_vid());
      let vid = nid.vid();
      let slot = match self.src.vix(vid) {
        Some(ix) => ix,
        None     => self.src.push(vid) };
      arg_slot.push(slot); }

    // untbl the function to give us the full BDD of our substitution.
    let tbl = fun_tbl(f);
    let tbl = if arg_slot.len() == self.src.num_vids() { tbl }
              else { dedup_fun_tbl(&tbl, &arg_slot, self.src.num_vids()) };
    self.sx = self.src.untbl(tbl, None);

    // everything's ready now, so just do it!
    self.dx = ctx;
    self.rv = v;
    self.sub()}

  fn get_all(&self, ctx: NID, nvars: usize)->HashSet<Reg> {

    // TODO: prove that we're only copying the nodes directly reachable from xctx.
    // Proper garbage collection should be sufficient for this.

    self.dst.validate("before get_all");

    // Copy from the scaffold to the BDD Base.
    // Each solution `Reg` contains one bit per input var.
    // To map it back to problem-land:  problem_var[i] = solution_var[self.vix(var(i))]
    // "pv" actually stands for permutation vector, but problem var works too. :)
    let mut bdd = crate::bdd::BddBase::new();
    let nid = self.dst.copy_to_bdd(&mut bdd, &[ctx])[0];

    let mut pv:Vec<usize> = vec![0;self.dst.vids.len()];
    for (i,v) in self.dst.vids.iter().enumerate() { pv[v.var_ix()] = i; }

    // TODO: fill in extra problem vars that got removed from the final scaffold.
    // !! It may be the case that the problem collapsed from n vars to n-k vars, but
    //    we still need the solution to be in terms of all n vars... Alternately, the
    //    SubSolver protocol could have an output field for discarded inputs.

    let mut res:HashSet<Reg> = HashSet::new();
    for reg in bdd.solutions_pad(nid, nvars) { res.insert(reg.permute_bits(&pv)); }
    res}

  fn status(&self) -> String { "".to_string() } // TODO
  fn dump(&self, step: usize, new: NID) { self.dst.save_dot(new, format!("xvhl-{:04}.dot", step).as_str()); }
  fn init_stats(&mut self) { }
  fn print_stats(&mut self) {
    // SwapSolver is a top-down solver: when it completes, the resulting BDD
    // has classified every point in the 2^N search space by construction.
    // See bex/doc/time-to-cover.md for the TTC metric this implies.
    println!("[swap solver: TTC = elapsed on completion; see doc/time-to-cover.md]");
  }

}

include!("test-swap.rs");
include!("test-swap-scaffold.rs");
