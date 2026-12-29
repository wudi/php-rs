use super::collect::{Graph, NodeKind, StrongNode};
use super::plain::PlainPass;
use super::roots::{Root, compact_roots, defer_overflow, push_root};
use super::trace::Trace;
use super::*;
use crate::array::BoxArray;
use crate::kernel::rc::KernelWeak;
use crate::object::Extra;
use crate::zval::ZRef;

#[test]
fn mixed_scan_invalidates_only_edges_before_a_tracer() {
    let graph = Graph::default();
    let array = ArrayHandle::new(ZArray::new());
    let key = graph.array(&array);
    let mut edges = StrongEdges::new(1);
    let duplicate = |_: &Graph, key, out: &mut Vec<Key>| {
        out.extend([key, key]);
        Trace::Stable
    };
    edges.trace(&graph, key, duplicate);
    edges.trace(&graph, 1, |_, _, _| Trace::Stable);
    edges.trace(&graph, 2, |_, _, _| Trace::Revisit);
    assert_eq!(edges.scanned(key), Some([key, key].as_slice()));
    assert_eq!(edges.scanned(1), Some([].as_slice()));
    assert_eq!(edges.scanned(2), None);
    edges.trace(&graph, 3, |_, _, _| Trace::Unstable);
    assert_eq!(edges.scanned(key), None);
    assert_eq!(edges.scanned(1), None);
    edges.trace(&graph, key, duplicate);
    assert_eq!(edges.scanned(key), Some([key, key].as_slice()));
    assert_eq!(edges.scanned(1), None);
}

#[test]
fn retracing_reuses_invalidated_storage_without_reviving_old_ranges() {
    let graph = Graph::default();
    let first = ArrayHandle::new(ZArray::new());
    let second = ArrayHandle::new(ZArray::new());
    let a = graph.array(&first);
    let b = graph.array(&second);
    let mut edges = StrongEdges::new(2);
    edges.trace(&graph, a, |_, _, out| {
        out.extend([a, b]);
        Trace::Stable
    });
    let (last, _) = edges.trace(&graph, b, |_, _, out| {
        out.push(a);
        Trace::Unstable
    });
    assert_eq!(last, [a]);
    edges.trace(&graph, b, |_, _, out| {
        out.extend([b, a]);
        Trace::Stable
    });
    assert_eq!(edges.targets, [b, a]);
    assert_eq!(edges.scanned(a), None);
    assert_eq!(edges.scanned(b), Some([b, a].as_slice()));
}

#[test]
fn object_marks_retire_before_callbacks_and_on_graph_drop() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let held = ZObj::new(ce.clone(), vec![], Extra::None);
    let live = ZObj::new(ce, vec![], Extra::None);
    {
        let graph = Graph::default();
        graph.object(live.rc());
        let key = graph.object(held.rc());
        assert_eq!(graph.object(held.rc()), key);
        assert_eq!(graph.strong_count(key), 1);
        assert!(graph.registry.borrow().indices.is_empty());
    }
    assert_eq!(held.gc_mark.get(), u32::MAX);
    assert_eq!(live.gc_mark.get(), u32::MAX);

    let graph = Graph::default();
    let key = graph.object(held.rc());
    let other = graph.object(live.rc());
    let dead = Node {
        kind: NodeKind::Obj,
        color: Color::Dead,
        rc: 0,
        hold: 0,
        extra_root: false,
        has_incoming: true,
    };
    graph.before_destructors(&[Some(dead), None]);
    assert_eq!(held.gc_mark.get(), u32::MAX);
    assert_eq!(live.gc_mark.get(), u32::MAX);
    assert_eq!(graph.object(held.rc()), key);
    assert_ne!(graph.object(live.rc()), other);
    assert!(graph.upgrade(other).is_none());
}

#[test]
fn graph_handles_count_without_owning_and_expire_safely() {
    let graph = Graph::default();
    let array = ArrayHandle::new(ZArray::new());
    let key = graph.array(&array);
    assert_eq!(graph.strong_count(key), 1);
    let Some(StrongNode::Arr(hold)) = graph.upgrade(key) else {
        panic!("live typed array handle");
    };
    assert!(ArrayHandle::ptr_eq(&array, &hold));
    assert_eq!(graph.strong_count(key), 2);
    drop(hold);
    drop(array);
    assert_eq!(graph.strong_count(key), 0);
    assert!(graph.upgrade(key).is_none());
}

#[test]
fn dropping_graph_handles_before_callbacks_preserves_unique_array_identity() {
    let graph = Graph::default();
    let mut array = ArrayHandle::new(ZArray::new());
    let original = ArrayHandle::as_ptr(&array);
    graph.array(&array);
    assert_eq!(ArrayHandle::weak_count(&array), 1);
    graph.clear();
    ArrayHandle::make_mut(&mut array).push(Zval::Long(1));
    assert_eq!(ArrayHandle::as_ptr(&array), original);
}

#[test]
fn callbacks_keep_only_indices_for_held_garbage() {
    let graph = Graph::default();
    let kept = ArrayHandle::new(ZArray::new());
    let live = ArrayHandle::new(ZArray::new());
    let first = graph.array(&kept);
    let second = graph.array(&live);
    let dead = Node {
        kind: NodeKind::Arr,
        color: Color::Dead,
        rc: 0,
        hold: 0,
        extra_root: false,
        has_incoming: true,
    };
    graph.before_destructors(&[Some(dead), None]);
    assert_eq!(ArrayHandle::weak_count(&kept), 0);
    assert_eq!(ArrayHandle::weak_count(&live), 0);
    assert!(graph.upgrade(first).is_none());
    assert_eq!(graph.array(&kept), first);
    assert_ne!(graph.array(&live), second);
    assert!(graph.upgrade(second).is_none());
    assert!(graph.upgrade(first).is_some());
}

#[test]
fn graph_weak_headers_do_not_retain_reference_payload_charges() {
    crate::mem::calibrate();
    let baseline = crate::mem::usage_now();
    let graph = Graph::default();
    let reference = ZRef::new(Zval::Null);
    {
        let _pause = crate::mem::pause();
        graph.reference(&reference.0);
    }
    let retained = crate::mem::usage_now();
    assert!(retained > baseline);
    drop(reference);
    assert_eq!(crate::mem::usage_now(), baseline);
    graph.clear();
    assert_eq!(crate::mem::usage_now(), baseline);
}

#[test]
fn object_roots_and_mixed_graph_never_acquire_weak_counts() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let o = ZObj::new_with_root_from_iter(ce, [Zval::Null].into_iter());
    assert_eq!(size_of::<Root>(), 2 * size_of::<usize>());
    assert_eq!(FlexRc::weak_count(o.rc()), 0);
    assert_ne!(o.gc_idx.get(), 0);
    reset();
    assert_eq!(o.gc_idx.get(), 0);
    drop(o.clone());
    let r = ZRef::new(Zval::new_arr());
    possible_ref_root(&r.0);
    assert_eq!(status().3, 2);
    assert_eq!(FlexRc::weak_count(o.rc()), 0);
    let mut graph = Graph::default();
    let mut scratch = GcScratch::default();
    assert_eq!(scratch.gather_roots(&mut graph, &[]), 2);
    assert_eq!(o.gc_idx.get(), 0);
    assert_eq!(FlexRc::weak_count(o.rc()), 0);
    assert_eq!(graph.strong_count(0), 2);
    assert_eq!(status().3, 0);
    drop(graph);
    drop(scratch);
    assert_eq!(o.refcount(), 1);
    assert_eq!(o.gc_mark.get(), u32::MAX);
}

#[test]
fn graph_never_resolves_a_reused_handle_as_a_tracer_temporary() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let graph = Graph::default();
    let first = ZObj::new_empty(ce.clone(), Extra::None);
    let handle = first.handle();
    let old_key = graph.object(first.rc());
    drop(first);
    let next = ZObj::new_empty(ce, Extra::None);
    assert_eq!(next.handle(), handle);
    assert!(graph.upgrade(old_key).is_none());
    let key = graph.object(next.rc());
    assert_ne!(key, old_key);
    assert_eq!(graph.strong_count(old_key), 0);
    assert_eq!(graph.strong_count(key), 1);
    assert_eq!(FlexRc::weak_count(next.rc()), 0);
    drop(graph);
    assert_eq!(next.gc_mark.get(), u32::MAX);
}

#[test]
fn stale_root_cannot_select_a_replacement_without_the_matching_index() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    for mixed in [false, true] {
        let object = ZObj::new_empty(ce.clone(), Extra::None);
        // Model handle and slab reuse after a removal missed its borrow.
        push_root(Root::object(&object));
        let reference = ZRef::new(Zval::new_arr());
        if mixed {
            possible_ref_root(&reference.0);
        }
        let runs = status().0;
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(status().0 - runs, i64::from(mixed));
        assert_eq!(status().3, 0);
        assert_eq!(object.gc_mark.get(), u32::MAX);
    }
}

#[test]
fn native_tracer_unwind_retires_marks_and_allows_new_roots() {
    struct PanicOnce(Cell<bool>);
    impl crate::object::NativeData for PanicOnce {
        fn trace(&self, _: &mut dyn FnMut(&Zval)) {
            if self.0.replace(false) {
                std::panic::resume_unwind(Box::new(()));
            }
        }
    }

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let o = ZObj::new_empty(ce, Extra::None);
    o.attach_native(PanicOnce(Cell::new(true))).unwrap();
    o.note_possible_root();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.gc_collect_cycles()));
    assert!(result.is_err());
    assert!(!active());
    assert_eq!(o.gc_mark.get(), u32::MAX);
    assert_eq!(o.gc_idx.get(), 0);
    assert_eq!(FlexRc::weak_count(o.rc()), 0);
    o.note_possible_root();
    assert_eq!(status().3, 1);
    assert_eq!(vm.gc_collect_cycles(), 0);
    assert_eq!(status().3, 0);
}

#[test]
fn collecting_destructor_can_drop_and_buffer_new_objects_for_the_rerun() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            class Cycle {
                public $self;
                public function __destruct() {
                    echo "dtor/", gc_collect_cycles(), "/";
                    $temp = new stdClass;
                    $copy = $temp;
                    unset($copy, $temp);
                    $other = new stdClass;
                    $other->self = $other;
                }
            }
            $o = new Cycle;
            $o->self = $o;
            $weak = WeakReference::create($o);
            unset($o);
            echo gc_collect_cycles(), "/", (int) is_null($weak->get()), "/", gc_collect_cycles();
        "#,
    );
    assert_eq!(vm.take_output(), b"dtor/0/2/1/0");
    assert_eq!(status, 0);
}

#[test]
fn scalar_array_cycles_preserve_weak_references_and_destructor_order() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let exit = vm.run_direct(
        r#"
            class Leaf {
                public $self, $empty, $items;
                public function __construct(public $id) {
                    $this->self = $this;
                    $this->empty = [$id];
                    unset($this->empty[0]);
                    $this->items = ['k' => [(string) $id], 'empty' => []];
                }
            }
            class FinalLeaf extends Leaf {
                public function __destruct() { echo $this->id; }
            }
            gc_collect_cycles();
            function collectLeaves($class) {
                $a = WeakReference::create(new $class(1));
                $b = WeakReference::create(new $class(2));
                $before = gc_status();
                $count = gc_collect_cycles();
                $after = gc_status();
                echo "/", $count, "/", $after['collected'] - $before['collected'],
                    "/", $after['runs'] - $before['runs'], "/", $after['roots'],
                    "/", (int) is_null($a->get()), (int) is_null($b->get()), "\n";
            }
            collectLeaves(Leaf::class);
            collectLeaves(FinalLeaf::class);
            "#,
    );
    assert_eq!(exit, 0);
    assert_eq!(vm.take_output(), b"/8/8/1/0/11\n21/8/8/2/0/11\n");
}

#[test]
fn linked_nodes_with_nested_data_use_plain_collection() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let exit = vm.run_direct(
        r#"
            class Data {
                public $data;
                function __construct($value) {
                    $this->data = ['attributes' => $value === null ? [] : ['class' => $value]];
                }
            }
            class Node {
                public $parent, $child, $prev, $next, $data;
                function __construct($value) {
                    $this->data = new Data($value);
                }
            }
            gc_collect_cycles();
            $root = new Node(null);
            $a = new Node("code");
            $b = new Node(null);
            $root->child = $a;
            $a->parent = $b->parent = $root;
            $a->next = $b;
            $b->prev = $a;
            unset($root, $a, $b);
            $before = gc_status();
            $count = gc_collect_cycles();
            $after = gc_status();
            echo $count, "/", $after["collected"] - $before["collected"],
                "/", $after["runs"] - $before["runs"], "/", $after["roots"], "\n";
            "#,
    );
    assert_eq!(exit, 0);
    // Three nodes, three data objects, three outer arrays and one
    // mutable inner array. Both empty array literals are immutable.
    assert_eq!(vm.take_output(), b"10/10/1/0\n");
    assert_eq!(vm.gc_scratch.fast_release.len(), 6);
}

#[test]
fn private_scalar_arrays_follow_white_owners_in_both_collectors() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
    assert_eq!(size_of::<FastGcNode>(), 16);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<ZObject>(), 112);
    for force_mixed in [false, true] {
        reset();
        vm.gc_scratch = GcScratch::default();
        let mut emptied = ZArray::from_list(vec![Zval::Long(7)]);
        emptied.remove_at(0);
        assert!(emptied.is_empty() && !emptied.is_immutable());
        let literal = ArrayHandle::new(ZArray::from_list(vec![Zval::new_arr()]));
        register_immutable(&literal);
        let text = crate::zval::ZStr::from_slice(b"owned string");
        let root = ZObj::new(
            ce.clone(),
            vec![
                Zval::Null,
                nested(Zval::arr(emptied), 1),
                nested(Zval::Arr(literal), 2),
            ],
            Extra::None,
        );
        let child = ZObj::new(
            ce.clone(),
            vec![
                Zval::Obj(root.clone()),
                Zval::new_arr(),
                nested(
                    Zval::arr(ZArray::from_list(vec![
                        Zval::Long(1),
                        Zval::Str(text.clone()),
                    ])),
                    2,
                ),
            ],
            Extra::None,
        );
        let handles = (root.handle(), child.handle());
        root.props.borrow_mut()[0] = Zval::Obj(child);
        drop(root);
        // An unrelated live reference forces the same graph through gc_run.
        let reference = ZRef::new(Zval::new_arr());
        if force_mixed {
            possible_ref_root(&reference.0);
        }
        // Two objects and 2 + 2 + 1 + 3 mutable array tables.
        assert_eq!(vm.gc_collect_cycles(), 10);
        assert_eq!(status(), (1, 10, THRESHOLD_DEFAULT, 0));
        assert_eq!(text.rc_count(), 1);
        assert_eq!(
            vm.gc_scratch.fast_release.len(),
            if force_mixed { 0 } else { 2 }
        );
        let first = ZObj::new_empty(ce.clone(), Extra::None);
        let second = ZObj::new_empty(ce.clone(), Extra::None);
        assert_eq!((first.handle(), second.handle()), handles);
    }
}

fn nested(value: Zval, levels: usize) -> Zval {
    (0..levels).fold(value, |v, _| Zval::arr(ZArray::from_list(vec![v])))
}

fn scalar_tree_cycle(extra: Zval) -> crate::object::WeakZObj {
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
    let object = ZObj::new(
        ce,
        vec![Zval::Null, nested(Zval::Long(42), 2), extra],
        Extra::None,
    );
    object.props.borrow_mut()[0] = Zval::Obj(object.clone());
    object.downgrade()
}

#[test]
fn expired_and_empty_maps_allow_plain_cycles_until_an_entry_is_added() {
    use crate::builtins::classobj;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let ce = vm.find_class(b"WeakMap").unwrap();
    drop(vm.instantiate_raw(&ce));
    assert!(classobj::has_registered_maps());
    reset();
    let dead = scalar_tree_cycle(Zval::Null);
    assert_eq!(vm.gc_collect_cycles(), 3);
    assert!(!classobj::has_registered_maps());
    assert!(dead.upgrade().is_none());
    assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));

    vm.gc_scratch = GcScratch::default();
    let map = vm.instantiate_raw(&ce);
    let dead = scalar_tree_cycle(Zval::Null);
    assert_eq!(vm.gc_collect_cycles(), 3);
    assert!(dead.upgrade().is_none());
    assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    assert_eq!(status(), (2, 6, THRESHOLD_DEFAULT, 0));
    assert_eq!(map.refcount(), 1);
    assert!(classobj::has_registered_maps());
    assert!(!classobj::has_active_maps());
    // The only path back to the key is the map's conditional value.
    let key = ZObj::new_empty(vm.find_class(b"stdClass").unwrap(), Extra::None);
    let weak = key.downgrade();
    classobj::set_dim(&mut vm, &map, Some(Zval::Obj(key.clone())), Zval::Obj(key));
    let mut scratch = GcScratch::default();
    assert!(matches!(
        vm.try_gc_run_plain_objects(&[], &mut scratch),
        PlainPass::Skipped
    ));
    assert_eq!(classobj::iter_len(&map), 1);
    assert_eq!(vm.gc_collect_cycles(), 1);
    assert!(weak.upgrade().is_none());
    assert_eq!(classobj::iter_len(&map), 0);
    assert_eq!(status(), (3, 7, THRESHOLD_DEFAULT, 0));
}

#[test]
fn empty_map_uses_plain_collection_unless_it_has_dynamic_edges() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let ce = vm.find_class(b"WeakMap").unwrap();
    for back_edge in [false, true] {
        let map = vm.instantiate_raw(&ce);
        let weak = map.downgrade();
        reset();
        vm.gc_scratch = GcScratch::default();
        let dead = scalar_tree_cycle(Zval::Obj(map.clone()));
        if back_edge {
            // Model a strong back edge separately from the native entries
            // so the registered map itself belongs to the cycle.
            let node = ZObj::from_rc(dead.upgrade().unwrap());
            map.dyn_props
                .replace(Some(BoxArray::new(ZArray::from_list(vec![Zval::Obj(
                    node,
                )]))));
        }
        drop(map);
        assert_eq!(status().3, 2);
        assert_eq!(vm.gc_collect_cycles(), 4);
        assert_eq!(vm.gc_scratch.fast_nodes.len(), 2);
        assert_eq!(
            vm.gc_scratch.fast_release.len(),
            if back_edge { 0 } else { 2 }
        );
        assert_eq!(vm.gc_scratch.mixed_nodes.capacity() >= 2, back_edge);
        assert!(weak.upgrade().is_none() && dead.upgrade().is_none());
        assert!(!crate::builtins::classobj::has_active_maps());
        assert!(!crate::builtins::classobj::has_registered_maps());
        assert_eq!(status(), (1, 4, THRESHOLD_DEFAULT, 0));
    }
}

#[test]
fn reassigned_scalar_roots_survive_plain_and_mixed_cycles() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    for mixed in [false, true] {
        reset();
        vm.gc_scratch = GcScratch::default();
        let text = crate::zval::ZStr::from_slice(b"counted scalar");
        let refs = [
            Zval::Null,
            Zval::Bool(false),
            Zval::Long(3),
            Zval::Double(0.5),
            Zval::Str(text.clone()),
        ]
        .map(|value| {
            let r = ZRef::new(Zval::new_arr());
            drop(r.clone());
            assert_ne!(r.0.gc_idx.get(), 0);
            drop(r.set(value));
            r
        });
        push_root(Root::Ref(KernelWeak::new()));
        let dead = scalar_tree_cycle(if mixed {
            Zval::Ref(refs[4].clone())
        } else {
            Zval::Null
        });
        assert_eq!(status(), (0, 0, THRESHOLD_DEFAULT, 7));
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert!(dead.upgrade().is_none());
        assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
        assert_eq!(vm.gc_scratch.fast_nodes.len(), 1);
        assert_eq!(vm.gc_scratch.fast_release.len(), usize::from(!mixed));
        assert_eq!(vm.gc_scratch.refs.capacity() >= refs.len(), mixed);
        assert!(
            refs.iter()
                .all(|r| r.refcount() == 1 && r.0.gc_idx.get() == 0)
        );
        assert_eq!(text.rc_count(), 2);
        assert!(matches!(&*refs[4].borrow(), Zval::Str(s) if s.as_bytes() == b"counted scalar"));
        drop(refs[0].set(Zval::new_arr()));
        drop(refs[0].clone());
        assert_eq!(status().3, 1);
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(status(), (2, 3, THRESHOLD_DEFAULT, 0));
    }
}

#[test]
fn reference_to_a_buffered_object_stays_external_until_a_back_edge_is_found() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"link".into()));
    let target = ZObj::new(ce, vec![Zval::Null], Extra::None);
    let weak = target.downgrade();
    let reference = ZRef::new(Zval::Obj(target.clone()));
    possible_ref_root(&reference.0);
    target.props.borrow_mut()[0] = Zval::Obj(target.clone());
    drop(target);
    let dead = scalar_tree_cycle(Zval::Null);
    assert_eq!(vm.gc_collect_cycles(), 3);
    assert!(dead.upgrade().is_none());
    assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    assert_eq!(vm.gc_scratch.mixed_nodes.capacity(), 0);
    assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));

    // The same root now has an incoming edge. A retry must include
    // the reference in the graph without counting it as garbage.
    let target = ZObj::from_rc(weak.upgrade().unwrap());
    target.props.borrow_mut()[0] = Zval::Ref(reference.clone());
    drop(reference);
    drop(target);
    assert_eq!(vm.gc_collect_cycles(), 1);
    assert!(weak.upgrade().is_none());
    assert!(vm.gc_scratch.mixed_nodes.capacity() >= 2);
    assert_eq!(status(), (2, 4, THRESHOLD_DEFAULT, 0));
}

#[test]
fn scalar_root_preserves_compaction_order_on_white_destructor_retry() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            "class Collectible {
                public $id, $link;
                function __destruct() { echo $this->id; }
            }"
        ),
        0
    );
    let ce = vm.find_class(b"Collectible").unwrap();
    reset();
    let scalar = ZRef::new(Zval::new_arr());
    possible_ref_root(&scalar.0);
    drop(scalar.set(Zval::Null));
    for id in [1, 2] {
        let object = ZObj::new(ce.clone(), vec![Zval::Long(id), Zval::Null], Extra::None);
        object.props.borrow_mut()[1] = Zval::Obj(object.clone());
    }
    assert_eq!(status().3, 3);
    // The last white root fills the black reference's slot first.
    assert_eq!(vm.gc_collect_cycles(), 2);
    assert_eq!(vm.take_output(), b"21");
    assert_eq!(status(), (2, 2, THRESHOLD_DEFAULT, 0));
    assert_eq!((scalar.0.gc_idx.get(), scalar.refcount()), (0, 1));
}

#[test]
fn uninspectable_or_collectable_reference_leaves_the_whole_buffer_intact() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let first = ZRef::new(Zval::new_arr());
    possible_ref_root(&first.0);
    drop(first.set(Zval::Long(7)));
    let dead = scalar_tree_cycle(Zval::Null);
    let last = ZRef::new(Zval::new_arr());
    possible_ref_root(&last.0);
    let mut scratch = GcScratch::default();
    for borrowed in [false, true] {
        let guard = borrowed.then(|| last.borrow_mut());
        assert!(matches!(
            vm.try_gc_run_plain_objects(&[], &mut scratch),
            PlainPass::Skipped
        ));
        assert_eq!((first.0.gc_idx.get(), last.0.gc_idx.get()), (1, 3));
        assert_eq!(status().3, 3);
        assert!(scratch.fast_objs.is_empty() && scratch.slots.is_empty());
        drop(guard);
        drop(last.set(Zval::Null));
    }
    assert_eq!(vm.gc_collect_cycles(), 3);
    assert!(dead.upgrade().is_none());
    assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
}

#[test]
fn edgeless_roots_retire_marks_without_a_traversal_stack() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"leaf".into()));
    let leaves: Vec<_> = (0..32)
        .map(|i| {
            let leaf = ZObj::new(ce.clone(), vec![Zval::Long(i)], Extra::None);
            leaf.note_possible_root();
            leaf
        })
        .collect();
    let mut scratch = GcScratch::default();
    assert!(matches!(
        vm.try_gc_run_plain_objects(&[], &mut scratch),
        PlainPass::Collected(0, 32)
    ));
    assert_eq!(status(), (1, 0, THRESHOLD_DEFAULT, 0));
    assert_eq!(scratch.fast_stack.capacity(), 0);
    for leaf in &leaves {
        assert_eq!((leaf.gc_idx.get(), leaf.gc_mark.get()), (0, u32::MAX));
        assert_eq!(leaf.refcount(), 1);
    }
    leaves[0].props.borrow_mut()[0] = Zval::Obj(leaves[0].clone());
    drop(leaves);
    assert!(matches!(
        vm.try_gc_run_plain_objects(&[], &mut scratch),
        PlainPass::Collected(1, 1)
    ));
    assert_eq!(status(), (2, 1, THRESHOLD_DEFAULT, 0));
}

#[test]
fn plain_collection_excludes_live_scalar_arrays_and_immutable_literals() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
    let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(42)]));
    let ptr = ArrayHandle::as_ptr(&array);
    let live = ZObj::new(
        ce.clone(),
        vec![Zval::Null, nested(Zval::Arr(array), 1)],
        Extra::None,
    );
    live.props.borrow_mut()[0] = Zval::Obj(live.clone());
    live.note_possible_root();
    let literal = ArrayHandle::new(ZArray::new());
    register_immutable(&literal);
    let dead = ZObj::new(ce, vec![Zval::Null, Zval::Arr(literal)], Extra::None);
    dead.props.borrow_mut()[0] = Zval::Obj(dead.clone());
    drop(dead);
    let mut scratch = GcScratch::default();
    assert!(matches!(
        vm.try_gc_run_plain_objects(&[], &mut scratch),
        PlainPass::Collected(1, 2)
    ));
    assert_eq!(status(), (1, 1, THRESHOLD_DEFAULT, 0));
    assert_eq!(live.gc_mark.get(), u32::MAX);
    {
        let props = live.props.borrow();
        let Zval::Arr(outer) = &props[1] else {
            panic!("lost outer array");
        };
        let Some((_, Zval::Arr(inner))) = outer.nth_entry(0) else {
            panic!("lost inner array");
        };
        assert_eq!(ArrayHandle::as_ptr(&inner), ptr);
        assert!(matches!(inner.nth_entry(0), Some((_, Zval::Long(42)))));
    }
    drop(live);
    assert_eq!(vm.gc_collect_cycles(), 3);
    assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    assert_eq!(status(), (2, 4, THRESHOLD_DEFAULT, 0));
}

#[test]
fn array_edges_preserve_counts_and_unwind_speculative_holds_on_a_miss() {
    fn check(make: impl FnOnce(&ZObj) -> (Zval, Zval), expected: i64, plain: bool) {
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        let o = ZObj::new(ce, vec![Zval::Null; 4], Extra::None);
        let weak = o.downgrade();
        let (a, b) = make(&o);
        // Visit a private leaf first. It must count only once on retry.
        {
            let mut props = o.props.borrow_mut();
            props[0] = Zval::Obj(o.clone());
            props[1] = Zval::new_arr();
            props[2] = a;
            props[3] = b;
        }
        drop(o);
        assert_eq!(vm.gc_collect_cycles(), expected);
        assert!(!vm.gc_scratch.fast_nodes.is_empty());
        assert_eq!(vm.gc_scratch.fast_release.len(), usize::from(plain));
        assert_eq!(vm.gc_scratch.mixed_nodes.capacity() == 0, plain);
        assert!(vm.gc_scratch.fast_arrays.is_empty());
        assert!(vm.gc_scratch.fast_array_keys.is_empty());
        assert!(weak.upgrade().is_none());
        assert_eq!(status(), (1, expected, THRESHOLD_DEFAULT, 0));
    }
    let _request = crate::RequestGuard::begin();
    for table in [ZArray::new(), ZArray::from_list(vec![Zval::Long(4)])] {
        let held = ArrayHandle::new(table);
        let len = held.len();
        check(|_| (Zval::Arr(held.clone()), Zval::Null), 2, true);
        check(|_| (Zval::Arr(held.native_alias()), Zval::Null), 2, true);
        check(
            |_| (nested(Zval::Arr(held.clone()), 1), Zval::Null),
            3,
            true,
        );
        check(
            |_| (nested(Zval::Arr(held.native_alias()), 1), Zval::Null),
            3,
            true,
        );
        assert_eq!(ArrayHandle::strong_count(&held), 1);
        assert_eq!(held.len(), len);
        if len != 0 {
            assert!(matches!(held.nth_entry(0), Some((_, Zval::Long(4)))));
        }
        // No surviving owner: two white edges count the table once.
        check(|_| (Zval::Arr(held.clone()), Zval::Arr(held)), 3, true);
    }
    for depth in [0, 1] {
        let array = ArrayHandle::new(ZArray::new());
        let weak = ArrayHandle::downgrade(&array);
        check(
            |_| (nested(Zval::Arr(array), depth), Zval::Null),
            3 + depth as i64,
            false,
        );
        assert!(weak.upgrade().is_none());
    }
    check(|o| (nested(Zval::Obj(o.clone()), 1), Zval::Null), 3, true);
    check(|o| (nested(Zval::Obj(o.clone()), 2), Zval::Null), 4, true);
    check(
        |_| (nested(Zval::Ref(ZRef::new(Zval::Long(1))), 2), Zval::Null),
        4,
        false,
    );
    check(
        |o| {
            (
                nested(Zval::Ref(ZRef::new(Zval::Obj(o.clone()))), 1),
                Zval::Null,
            )
        },
        3,
        false,
    );
    check(|_| (nested(Zval::new_arr(), 9), Zval::Null), 12, true);
    let resource = crate::resource::Resource::new(1, crate::resource::ResourceKind::Closed);
    check(
        |_| (nested(Zval::Resource(resource.into()), 2), Zval::Null),
        4,
        false,
    );
}

#[test]
fn shared_scalar_leaves_count_once_only_when_all_owners_die() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let exit = vm.run_direct(
        r#"
            class Box {
                public $self, $nested, $empty;
                function __construct($leaf, $empty) {
                    $this->self = $this;
                    $this->nested = [$leaf];
                    $this->empty = $empty;
                }
            }
            class FinalBox extends Box {
                function __destruct() { echo "d"; }
            }
            function collectBoxes($class, $keep) {
                $leaf = [$keep];
                $empty = [$keep];
                unset($empty[0]);
                $a = new $class($leaf, $empty);
                $b = new $class($leaf, $empty);
                unset($a, $b);
                if (!$keep) unset($leaf, $empty);
                $before = gc_status();
                $count = gc_collect_cycles();
                $after = gc_status();
                echo $count, "/", $after['collected'] - $before['collected'],
                    "/", $after['runs'] - $before['runs'], "/", $after['roots'], "\n";
            }
            gc_collect_cycles();
            collectBoxes(Box::class, true);
            collectBoxes(Box::class, false);
            collectBoxes(FinalBox::class, true);
            collectBoxes(FinalBox::class, false);
        "#,
    );
    assert_eq!(exit, 0);
    assert_eq!(
        vm.take_output(),
        b"4/4/1/0\n6/6/1/0\ndd4/4/2/0\ndd6/6/2/0\n"
    );
}

#[test]
fn shared_table_with_repeated_edges_preserves_live_cycles_and_handle_order() {
    let _request = crate::RequestGuard::begin();
    for mixed in [false, true] {
        let mut vm = Vm::new();
        reset();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
        let root = ZObj::new(ce.clone(), vec![Zval::Null; 2], Extra::None);
        let child = ZObj::new(ce.clone(), vec![Zval::Obj(root.clone())], Extra::None);
        let handles = (root.handle(), child.handle());
        let weak = root.downgrade();
        let table = ArrayHandle::new(ZArray::from_list(vec![
            Zval::Obj(child.clone()),
            Zval::Obj(child),
        ]));
        root.props.borrow_mut().fill(Zval::Arr(table.clone()));
        drop(root);
        let reference = ZRef::new(Zval::new_arr());
        if mixed {
            possible_ref_root(&reference.0);
        }
        assert_eq!(vm.gc_collect_cycles(), 0);
        assert_eq!(status(), (1, 0, THRESHOLD_DEFAULT, 0));
        assert_eq!(ArrayHandle::strong_count(&table), 3);
        let root = weak.upgrade().unwrap();
        possible_root(&root);
        drop(root);
        drop(table);
        if mixed {
            possible_ref_root(&reference.0);
        }
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert_eq!(status(), (2, 3, THRESHOLD_DEFAULT, 0));
        assert!(weak.upgrade().is_none());
        assert_eq!(vm.gc_scratch.fast_release.len(), if mixed { 0 } else { 2 });
        let first = ZObj::new_empty(ce.clone(), Extra::None);
        let second = ZObj::new_empty(ce, Extra::None);
        assert_eq!((first.handle(), second.handle()), handles);
    }
}

#[test]
fn dynamic_edges_preserve_handle_order_and_rebuffer_survivors() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"link".into()));
    for mixed in [false, true] {
        let mut vm = Vm::new();
        reset();
        let root = ZObj::new_empty(ce.clone(), Extra::None);
        let child = ZObj::new(ce.clone(), vec![Zval::Obj(root.clone())], Extra::None);
        let live = ZObj::new_empty(ce.clone(), Extra::None);
        let handles = (root.handle(), child.handle());
        let values = vec![nested(Zval::Obj(child), 2), Zval::Obj(live.clone())];
        root.dyn_props
            .replace(Some(BoxArray::new(ZArray::from_list(values))));
        drop(root);
        let force = ZRef::new(Zval::new_arr());
        if mixed {
            possible_ref_root(&force.0);
        }
        assert_eq!(vm.gc_collect_cycles(), 4);
        assert_eq!(status(), (1, 4, THRESHOLD_DEFAULT, 1));
        assert_eq!((live.gc_idx.get(), live.refcount()), (1, 1));
        assert_eq!(vm.gc_scratch.fast_release.len(), if mixed { 0 } else { 2 });
        assert_eq!(vm.gc_scratch.fast_array_keys.capacity(), 0);
        let first = ZObj::new_empty(ce.clone(), Extra::None);
        let second = ZObj::new_empty(ce.clone(), Extra::None);
        assert_eq!((first.handle(), second.handle()), handles);
    }
}

#[test]
fn dense_release_recovers_large_incoming_counts_from_the_pinned_owner() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"link".into()));
    let root = ZObj::new(ce.clone(), vec![Zval::Null], Extra::None);
    let child = ZObj::new(ce.clone(), vec![Zval::Obj(root.clone())], Extra::None);
    let sibling = ZObj::new_empty(ce.clone(), Extra::None);
    let handles = (root.handle(), child.handle(), sibling.handle());
    // The sibling separates releases 65,535 and 65,536. Truncating the
    // count would retire the child first and swap their reused handles.
    let mut values: Vec<_> = (0..u16::MAX).map(|_| Zval::Obj(child.clone())).collect();
    values.push(Zval::Obj(sibling));
    values.push(Zval::Obj(child));
    root.props.borrow_mut()[0] = Zval::arr(ZArray::from_list(values));
    drop(root);
    assert_eq!(vm.gc_collect_cycles(), 4);
    assert_eq!(vm.gc_scratch.fast_release.len(), 3);
    assert_eq!(status(), (1, 4, THRESHOLD_DEFAULT, 0));
    let first = ZObj::new_empty(ce.clone(), Extra::None);
    let second = ZObj::new_empty(ce.clone(), Extra::None);
    let third = ZObj::new_empty(ce, Extra::None);
    assert_eq!((first.handle(), second.handle(), third.handle()), handles);
}

#[test]
fn scalar_dynamic_properties_drop_keys_without_counting_the_property_table() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let key = crate::zval::ZStr::from_slice(b"dynamic");
    for empty in [true, false] {
        reset();
        vm.gc_scratch = GcScratch::default();
        let dead = scalar_tree_cycle(Zval::Null);
        let mut props = ZArray::new();
        if !empty {
            props.set(crate::array::Key::Str(key.clone()), Zval::Str(key.clone()));
        }
        dead.upgrade()
            .unwrap()
            .dyn_props
            .replace(Some(BoxArray::new(props)));
        assert_eq!(vm.gc_collect_cycles(), 3);
        assert_eq!(status(), (1, 3, THRESHOLD_DEFAULT, 0));
        assert!(dead.upgrade().is_none());
        assert_eq!(key.rc_count(), 1);
        assert_eq!(vm.gc_scratch.fast_release.len(), 1);
    }
}

#[test]
fn live_captures_and_iterator_backing_keep_their_edges() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert_eq!(
        vm.run_direct(
            r#"
            class Link { public $next, $items; }
            $n = new Link;
            $n->next = $n;
            $value = 7;
            $read = static function () use ($n, &$value) { return [$n, $value]; };
            $it = new ArrayIterator([$n, $read]);
            $dead = new Link;
            $dead->next = $dead;
            $dead->items = [$it, $read];
            unset($dead, $n);
            $before = gc_status();
            $count = gc_collect_cycles();
            $after = gc_status();
            echo $count, "/", $after["collected"] - $before["collected"], "/",
                $after["runs"] - $before["runs"], "/", $after["roots"], "\n";
            $value++;
            echo (int) ($it[0] === $read()[0]), "/", $read()[1], "\n";
        "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"2/2/1/2\n1/8\n");
    assert_eq!(vm.gc_scratch.fast_release.len(), 1);
}

#[test]
fn white_captures_and_iterators_retry_with_original_array_counts() {
    let _request = crate::RequestGuard::begin();
    for (value, expected) in [
        ("static fn() => $n", b"3/0"),
        ("new ArrayIterator([$n])", b"4/0"),
    ] {
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(&format!(
                r#"
                class Link {{ public $items; }}
                $n = new Link;
                $n->items = [{value}];
                unset($n);
                $count = gc_collect_cycles();
                echo $count, "/", gc_status()["roots"];
            "#
            )),
            0
        );
        assert_eq!(vm.take_output(), expected);
        assert!(vm.gc_scratch.fast_release.is_empty());
        assert!(vm.gc_scratch.mixed_nodes.capacity() > 0);
    }
}

#[test]
fn plain_cycle_releases_repeated_edges_and_rebuffers_the_survivor() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"node".into()));
    let new = || ZObj::new(ce.clone(), vec![Zval::Null; 5], Extra::None);
    let root = new();
    let child = new();
    let live = new();
    let handles = (root.handle(), child.handle());
    let text = crate::zval::ZStr::from_slice(b"cycle");
    {
        let mut props = root.props.borrow_mut();
        props[0] = Zval::Str(text.clone());
        props[1] = Zval::Obj(child.clone());
        props[2] = Zval::Obj(root.clone());
        props[3] = Zval::Obj(child.clone());
        props[4] = Zval::Obj(live.clone());
    }
    child.props.borrow_mut()[0] = Zval::Obj(root.clone());
    root.note_possible_root();
    // Leave only the root buffered. The first edge discovers the child.
    child.drop_borrow();
    drop(root);
    assert_eq!(status().3, 1);
    assert_eq!(vm.gc_collect_cycles(), 2);
    assert_eq!(live.refcount(), 1);
    assert_eq!(live.gc_mark.get(), u32::MAX);
    assert_eq!(live.gc_idx.get(), 1);
    assert_eq!(FlexRc::weak_count(live.rc()), 0);
    assert_eq!(text.rc_count(), 1);
    let first = new();
    let second = new();
    assert_eq!((first.handle(), second.handle()), handles);
    assert_eq!(vm.gc_collect_cycles(), 0);
    assert_eq!(live.gc_idx.get(), 0);
}

#[test]
fn root_buffer_is_nonowning_and_last_owner_removes_its_entry() {
    reset();
    let reference = ZRef::new(Zval::new_arr());
    let weak = KernelRc::downgrade(&reference.0);
    possible_ref_root(&reference.0);
    assert_eq!(reference.refcount(), 1);
    assert_eq!(status().3, 1);
    drop(reference);
    assert!(weak.upgrade().is_none());
    assert_eq!(status().3, 0);
    reset();
}

#[test]
fn request_teardown_upgrades_buffered_reference_cycles() {
    reset();
    let reference = ZRef::new(Zval::Null);
    let weak = KernelRc::downgrade(&reference.0);
    reference.set(Zval::Ref(reference.clone()));
    possible_ref_root(&reference.0);
    drop(reference);
    assert!(weak.upgrade().is_some());
    assert_eq!(status().3, 1);
    release_request_references();
    assert!(weak.upgrade().is_none());
    assert_eq!(status().3, 0);
    reset();
}

#[test]
fn expired_root_handles_are_skipped_safely() {
    let mut vm = Vm::new();
    reset();
    let reference = ZRef::new(Zval::Null);
    let weak = KernelRc::downgrade(&reference.0);
    drop(reference);
    // Model a stale entry without its normal owner-removal hook. Neither
    // request teardown nor collection may recover ownership from it.
    push_root(Root::Ref(weak));
    release_request_references();
    assert_eq!(vm.gc_collect_cycles(), 0);
    assert_eq!(status().3, 0);
    reset();
}

#[test]
fn root_buffer_reuses_last_freed_slots_and_evicts_stale_indices() {
    let mut vm = Vm::new();
    reset();
    let push = || push_root(Root::Ref(KernelWeak::new()));
    let remove = |slot| remove_root(&Cell::new(slot));

    assert_eq!([push(), push(), push(), push()], [1, 2, 3, 4]);
    remove(3);
    remove(1);
    assert_eq!([push(), push()], [1, 3]);

    remove(3);
    remove(4);
    assert_eq!(status().3, 2);
    assert_eq!([push(), push()], [4, 3]);
    remove(2);
    assert_eq!(vm.gc_collect_cycles(), 0);
    assert_eq!([push(), push(), push()], [1, 2, 3]);

    remove(2);
    reset();
    assert_eq!([push(), push()], [1, 2]);
    reset();
}

#[test]
fn reference_count_tracks_hole_reuse_and_buffer_clear() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let object = ZObj::new_empty(ce, Extra::None);
    let mut roots = RootBuffer::new();
    roots.push(Root::object(&object));
    roots.push(Root::Ref(KernelWeak::new()));
    assert_eq!(roots.references, 1);
    roots.remove(2, |_| false);
    assert_eq!(roots.references, 1);
    roots.remove(2, |_| true);
    assert_eq!(roots.references, 0);
    assert_eq!(roots.push(Root::object(&object)), 2);
    assert_eq!(roots.references, 0);
    roots.remove(1, |_| true);
    assert_eq!(roots.push(Root::Ref(KernelWeak::new())), 1);
    assert_eq!(roots.references, 1);
    assert_eq!(roots.slots.len(), 2);
    roots.clear();
    assert_eq!(roots.references, 0);
}

#[test]
fn stale_object_root_does_not_evict_a_reused_slot() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let stale = ZObj::new(ce.clone(), vec![], Extra::None);
    let live = ZObj::new(ce, vec![], Extra::None);
    live.note_possible_root();
    stale.gc_idx.set(live.gc_idx.get());
    drop(stale);
    assert_eq!(status().3, 1);
    drop(live);
    assert_eq!(status().3, 0);
}

#[test]
fn compact_holes_before_removing_live_roots() {
    // Root 0 is live. The last white root fills the hole first,
    // then root 2 replaces root 0 in the second compaction.
    let slots = [Some(0), None, Some(2), Some(3)];
    let marked: Vec<_> = compact_roots(slots.into_iter(), Option::is_some)
        .flatten()
        .collect();
    assert_eq!(marked, [0, 3, 2]);
    let white: Vec<_> = compact_roots(marked.into_iter(), |&k| k != 0).collect();
    assert_eq!(white, [2, 3]);
}

#[test]
fn mixed_pass_transfers_only_roots_in_compacted_order() {
    let _request = crate::RequestGuard::begin();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let a = ZObj::new(ce.clone(), vec![], Extra::None);
    let b = ZObj::new(ce.clone(), vec![], Extra::None);
    let child = ZObj::new(ce, vec![], Extra::None);
    let mut scratch = GcScratch::default();
    a.gc_idx.set(2);
    b.gc_idx.set(4);
    for (key, object) in [&a, &b, &child].into_iter().enumerate() {
        object.gc_mark.set(key as u32);
        scratch.fast_objs.push(Some(object.rc().clone()));
    }
    let mut graph = Graph::default();
    let nodes = scratch.transfer_object_roots(&mut graph, 2);
    assert_eq!(nodes.len(), 2);
    assert!(
        nodes
            .iter()
            .flatten()
            .all(|node| node.rc == 1 && node.kind == NodeKind::Obj)
    );
    assert!(scratch.fast_objs.is_empty());
    assert_eq!(scratch.roots.len(), 2);
    assert!(FlexRc::ptr_eq(scratch.roots[0].as_ref().unwrap(), a.rc()));
    assert!(FlexRc::ptr_eq(scratch.roots[1].as_ref().unwrap(), b.rc()));
    assert_eq!((a.gc_idx.get(), b.gc_idx.get()), (0, 0));
    assert_eq!(graph.len(), 2);
    assert_eq!((graph.object(a.rc()), graph.object(b.rc())), (0, 1));
    assert_eq!((graph.strong_count(0), graph.strong_count(1)), (2, 2));
    assert_eq!(child.gc_mark.get(), u32::MAX);
    assert_eq!(child.refcount(), 1);
    drop(graph);
    assert_eq!((a.gc_mark.get(), b.gc_mark.get()), (u32::MAX, u32::MAX));
}

#[test]
fn rooted_allocation_respects_suppression_and_defers_overflow() {
    use crate::object::object_by_handle;
    let mut vm = Vm::new();
    reset();
    let ce = crate::class::class_by_id(crate::class::reserve_class_id(&"root".into()));
    let allocate =
        || ZObj::new_with_root_from_iter(ce.clone(), [Zval::Null, Zval::Long(8)].into_iter());
    crate::safepoint::assign(crate::safepoint::OVERFLOW, true);
    let overflowed = allocate();
    crate::safepoint::assign(crate::safepoint::OVERFLOW, false);
    assert_eq!(overflowed.gc_idx.get(), 0);
    drop(overflowed);
    let suppressed = suppress_roots(allocate);
    assert_eq!(suppressed.gc_idx.get(), 0);
    let handle = suppressed.handle();
    drop(suppressed);

    THRESHOLD.with(|t| t.set(2));
    with_roots(|roots| roots.borrow_mut().threshold = 2);
    let first = allocate();
    assert_eq!(first.handle(), handle);
    assert_eq!(first.gc_idx.get(), 1);
    assert!(ZObj::ptr_eq(&first, &object_by_handle(handle).unwrap()));
    assert_eq!(first.refcount(), 1);
    assert_eq!(status().3, 1);
    let next = allocate();
    assert!(is_pending());
    assert_eq!(next.gc_idx.get(), 0);
    assert_eq!(next.refcount(), 2);
    vm.gc_safepoint();
    assert!(!is_pending());
    assert_eq!(first.gc_idx.get(), 0);
    assert_eq!(next.gc_idx.get(), 1);
    assert_eq!(next.refcount(), 1);
    assert_eq!(FlexRc::weak_count(next.rc()), 0);
    drop((first, next));
    assert_eq!(status().3, 0);
    assert!(object_by_handle(handle).is_none());
    reset();
}

#[test]
fn holes_precede_threshold_and_collection_reuses_root_storage() {
    let mut vm = Vm::new();
    reset();
    THRESHOLD.with(|t| t.set(3));
    with_roots(|r| r.borrow_mut().threshold = 3);
    let register = || {
        let reference = ZRef::new(Zval::new_arr());
        possible_ref_root(&reference.0);
        reference
    };
    let first = register();
    let second = register();
    drop(first);
    let third = register();
    assert_eq!(third.0.gc_idx.get(), 1);
    assert!(!is_pending());
    let capacity = with_roots(|roots| roots.borrow().slots.capacity());
    let fourth = register();
    assert_eq!(fourth.0.gc_idx.get(), 0);
    assert!(is_pending());
    vm.gc_safepoint();
    assert!(!is_pending());
    assert_eq!(second.0.gc_idx.get(), 0);
    assert_eq!(third.0.gc_idx.get(), 0);
    assert_eq!(fourth.0.gc_idx.get(), 1);
    assert_eq!(
        with_roots(|roots| roots.borrow().slots.capacity()),
        capacity
    );
    drop((second, third, fourth));
    reset();
}

#[test]
fn reset_does_not_rebuffer_owned_overflow_values() {
    reset();
    let owner = ZRef::new(Zval::new_arr());
    defer_overflow(Overflow::Ref(owner.clone()));
    reset();
    assert!(with_roots(|roots| roots.borrow().slots.is_empty()));
    assert!(OVERFLOW.with(|roots| roots.borrow().is_empty()));
    assert_eq!(owner.0.gc_idx.get(), 0);
    drop(owner);
    reset();
}

#[test]
fn request_teardown_breaks_cycles_in_unbuffered_overflow_references() {
    reset();
    let reference = ZRef::new(Zval::Null);
    let weak = KernelRc::downgrade(&reference.0);
    let mut array = ZArray::new();
    array.push(Zval::Ref(reference.clone()));
    reference.set(Zval::arr(array));
    defer_overflow(Overflow::Ref(reference));
    release_request_references();
    reset();
    assert!(weak.upgrade().is_none());
}
