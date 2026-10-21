<?php
// A derived class may redeclare an ancestor's private method: calls from the
// ancestor's scope still bind the ancestor's private one
class Bar
{
    public function pub()
    {
        $this->priv();
    }
    private function priv()
    {
        echo "Bar::priv\n";
    }
}
class Foo extends Bar
{
    public function priv()
    {
        echo "Foo::priv\n";
    }
}
$o = new Foo;
$o->pub();
$o->priv();

// static dispatch of an inherited-but-inaccessible method falls back to the
// current scope's __call, not the named class's
class A
{
    function __call($m, $a)
    {
        echo "A::__call($m)\n";
    }
}
class B extends A
{
    function __call($m, $a)
    {
        echo "B::__call($m)\n";
    }
    function test()
    {
        A::nope1();
        parent::nope2();
    }
}
(new B)->test();
