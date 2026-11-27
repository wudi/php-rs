<?php
$data=str_repeat("x\0\xff",21846);
$stream=fopen('php://temp','w+'); fwrite($stream,$data);
foreach([0,1,8191,8192,32742,32743,-1] as $length) {
    $result=stream_get_contents($stream,$length,0);
    echo $length,':',strlen($result),':',md5($result),':',ftell($stream),"\n";
}
fclose($stream);
class OwnedCopyStream {
    public $context;
    public static $data='';
    public static $nested=[];
    private $position=0;
    private $didNested=false;
    public function stream_open($path,$mode,$options,&$opened): bool { return true; }
    public function stream_stat() { return false; }
    public function stream_read($count) {
        if(!$this->didNested) {
            $this->didNested=true;
            $nested=fopen('php://temp','w+'); fwrite($nested,'nested'); rewind($nested);
            self::$nested[]=stream_get_contents($nested); fclose($nested);
            gc_collect_cycles();
        }
        $part=substr(self::$data,$this->position,min($count,17));
        $this->position+=strlen($part);
        return $part;
    }
    public function stream_eof(): bool { return $this->position>=strlen(self::$data); }
}
stream_wrapper_register('ownedcopy',OwnedCopyStream::class);
OwnedCopyStream::$data=substr($data,0,9000);
foreach([0,1,8192,-1] as $length) {
    $stream=fopen('ownedcopy://data','r');
    $result=stream_get_contents($stream,$length);
    echo 'user:',$length,':',strlen($result),':',md5($result),"\n";
    fclose($stream);
}
echo json_encode(OwnedCopyStream::$nested),"\n";
stream_wrapper_unregister('ownedcopy');
