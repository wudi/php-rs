use crate::array::Key;
use crate::class::DeclaredCastKeys;
use crate::vm::Vm;
use crate::zval::{ZRef, Zval};

#[test]
fn dynamic_cast_retains_sole_references_and_packs_numeric_only_keys() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            #[AllowDynamicProperties]
            class Holder { public int $value; }
            $o = new Holder;
            $o->{'0'} = 'a';
            $o->{'1'} = 'b';
            $a = (array) $o;
            echo (int) array_is_list($a), '/', implode('', $a), '/';
            $o->value = 7;
            $alias =& $o->value;
            unset($alias);
            $b = (array) $o;
            $b['value']++;
            $b[] = 'c';
            echo $o->value, '/', implode(',', array_keys($b)), '/', $b[2];
            "#,
    );
    assert_eq!(status, 0);
    assert_eq!(vm.take_output(), b"1/ab/8/value,0,1,2/c");
}

#[test]
fn declared_cast_tracks_initialization_and_dynamic_property_order() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            #[AllowDynamicProperties]
            class Row {
                protected string $name;
                public $missing = null, $items = [], $enabled = false;
                function init() { $this->name = 'live'; }
            }
            $row = new Row;
            echo count((array) $row), '/';
            $row->init();
            $a = (array) $row;
            $a['items'][] = 1;
            echo $a["\0*\0name"], '/', count($row->items), '/';
            unset($row->enabled);
            $row->extra = 3;
            $row->{'2'} = 4;
            $b = (array) $row;
            echo str_replace("\0", "-", implode(',', array_keys($b))), '/', $b[2];
            "#,
    );
    assert_eq!(status, 0);
    assert_eq!(
        vm.take_output(),
        b"3/live/0/-*-name,missing,items,extra,2/4"
    );
}

#[test]
fn declared_cast_reuses_shadowed_keys_but_reads_current_slots_and_aliases() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            class BaseRecord {
                private $key = 1;
                protected $count = 2;
                public $visible = 3;
                public int $unset;
            }
            class Record extends BaseRecord {
                private $key = 4;
                public $shared = 5;
                public $sole = 6;
            }
            $r = new Record;
            $alias =& $r->shared;
            $sole =& $r->sole;
            unset($sole);
            foreach ([1, 2] as $pass) {
                $a = (array) $r;
                foreach ($a as $k => $v) echo str_replace("\0", "/", $k), "=", $v, ";";
                echo "\n";
                $a["shared"]++;
                $a["sole"]++;
                unset($r->visible);
                $r->unset = 7;
            }
            echo $alias, "/", $r->sole;
        "#,
    );
    assert_eq!(
        vm.take_output(),
        b"/BaseRecord/key=1;/*/count=2;visible=3;/Record/key=4;shared=5;sole=6;\n\
          /BaseRecord/key=1;/*/count=2;unset=7;/Record/key=4;shared=6;sole=6;\n7/6"
    );
    assert_eq!(status, 0);
    let ce = &vm.classes[b"record".as_slice()];
    let DeclaredCastKeys::Dense(layout) = ce.declared_cast_keys.get().unwrap().as_ref() else {
        panic!("expected contiguous instance slots");
    };
    let keys = layout.keys();
    assert_eq!(keys.len(), ce.slots.len());
    assert!(keys.iter().all(|key| key.cached_array_hash() != 0));
    assert_eq!(keys[0].as_bytes(), b"\0BaseRecord\0key");
    assert_eq!(keys[1].as_bytes(), b"\0*\0count");
    assert_eq!(keys[2].as_bytes(), b"visible");
    assert_eq!(keys[4].as_bytes(), b"\0Record\0key");
}

#[test]
fn dense_cast_copies_live_owners_and_separates_only_sole_references() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            class Container {
                public $obj, $list = [1], $text = "ab", $only = 2, $alias = 3;
                public int $pending;
            }
            $o = new Container;
            $o->obj = (object) ['n' => 4];
            $ref =& $o->alias;
            $temp =& $o->only;
            unset($temp);
            $cast = (array) $o;
            $cast['obj']->n++;
            $cast['list'][] = 6;
            $cast['text'][0] = 'z';
            $cast['only']++;
            $cast['alias']++;
            echo count($cast), '/', $o->obj->n, '/', count($o->list), '/',
                $o->text, '/', $o->only, '/', $ref;
            "#,
    );
    assert_eq!(status, 0);
    assert_eq!(vm.take_output(), b"5/5/1/ab/2/4");
}

#[test]
fn complete_declared_casts_keep_shadowed_keys_and_independent_indexes() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    let status = vm.run_direct(
        r#"
            class ParentRow { private $id = 1; protected $name = 'x'; }
            class ChildRow extends ParentRow { private $id = 2; public int $n = 3; }
            $row = new ChildRow;
            $alias =& $row->n;
            unset($alias);
            $a = (array) $row;
            unset($a["\0ParentRow\0id"]);
            $a['n']++;
            $b = (array) $row;
            echo str_replace("\0", "/", implode(",", array_keys($b))), ":",
                implode(",", $b), ":", $a['n'], ":", (int) array_is_list($b);
            "#,
    );
    assert_eq!(status, 0);
    assert_eq!(
        vm.take_output(),
        b"/ParentRow/id,/*/name,/ChildRow/id,n:1,x,2,3:4:0"
    );
}

#[test]
fn indexed_cast_uses_declared_offsets_and_skips_uninitialized_slots() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct("class Sample { public $a; public $b; public int $c; public $d; }"),
        0
    );
    let slots = &vm.classes[b"sample".as_slice()].slots;
    let keys = DeclaredCastKeys::new(&[slots[3].clone(), slots[0].clone(), slots[2].clone()]);
    assert!(matches!(keys, DeclaredCastKeys::Indexed(..)));
    let shared = ZRef::new(Zval::Long(42));
    let mut props = [
        Zval::Ref(ZRef::new(Zval::Long(1))),
        Zval::Long(2),
        Zval::Undef,
        Zval::Ref(shared.clone()),
    ];
    let result = keys.to_array::<true>(&props, 0);
    assert_eq!(result.len(), 2);
    assert!(matches!(&*result.get_str(b"a").unwrap(), Zval::Long(1)));
    assert!(matches!(&*result.get_str(b"d").unwrap(), Zval::Ref(_)));
    assert_eq!(shared.refcount(), 3);
    assert!(result.get_str(b"b").is_none() && result.get_str(b"c").is_none());
    let retained = keys.to_array::<false>(&props, 2);
    assert!(matches!(&*retained.get_str(b"a").unwrap(), Zval::Ref(_)));
    assert_eq!(shared.refcount(), 4);
    drop((result, retained));
    props[2] = Zval::Long(9);
    let complete = keys.to_array::<true>(&props, 0);
    for (i, name) in ["d", "a", "c"].iter().enumerate() {
        assert_eq!(complete.find_pos(&Key::from(*name)), Some(i));
    }
    assert!(matches!(&*complete.get_str(b"c").unwrap(), Zval::Long(9)));
    assert!(matches!(&*complete.get_str(b"a").unwrap(), Zval::Long(1)));
}
