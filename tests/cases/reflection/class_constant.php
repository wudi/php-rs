<?php
// ReflectionClassConstant: getValue ignores visibility, hasType/getType,
// isDeprecated comes from #[\Deprecated] on the constant
class C {
    public const bool PUB = true;
    /** doc */
    protected const PROT = 4;
    private const PRIV = "keepOut";
    public final const FINAL = "foo";
    public const int TYPED = 7;
    #[\Deprecated]
    public const OLD = 1;
    #[\Deprecated(since: '8.4', message: 'use NEW')]
    public const OLDER = 2;
}
$o = new C;
foreach (['PUB', 'PROT', 'PRIV', 'FINAL', 'TYPED', 'OLD', 'OLDER'] as $n) {
    $r = new ReflectionClassConstant($o, $n);
    printf(
        "%s = %s mod=%d type=%s has=%d dep=%d\n",
        $n,
        var_export($r->getValue(), true),
        $r->getModifiers(),
        $r->getType() ?? 'NULL',
        $r->hasType(),
        $r->isDeprecated()
    );
}
echo new ReflectionClassConstant('C', 'PROT');
