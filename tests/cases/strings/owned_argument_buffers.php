<?php
class OwnedFormatArgument {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $format_values,$events;
        $events[]=$this->text;
        $format_values=[];
        gc_collect_cycles();
        return $this->text;
    }
}
$events=[];
$format_values=['first'=>new OwnedFormatArgument('one'),'hole'=>0,'last'=>7];
unset($format_values['hole']);
echo vsprintf('%s:%d',$format_values),':',count($format_values),"\n";
$format_values=[new OwnedFormatArgument('two'),9];
$length=vprintf('%s:%d',$format_values);
echo ':',$length,':',count($format_values),"\n";
$stream=fopen('php://memory','w+');
$format_values=[new OwnedFormatArgument('three'),11];
$length=vfprintf($stream,'%s:%d',$format_values);
rewind($stream);
echo stream_get_contents($stream),':',$length,':',count($format_values),"\n";
fclose($stream);
echo implode(',',$events),"\n";

// A formatter exception releases its snapshot after the callback unwinds.
class ThrowingOwnedFormatArgument {
    public function __toString(): string { throw new RuntimeException('format stopped'); }
}
try { vsprintf('%s',[new ThrowingOwnedFormatArgument]); }
catch(RuntimeException $exception) { echo $exception->getMessage(),"\n"; }
