<?php
interface RootTag {}
interface BranchTag extends RootTag {}
interface ExtraTag {}
trait Marker {}
class BaseItem implements BranchTag { use Marker; }
class MiddleItem extends BaseItem {}
class LeafItem extends MiddleItem implements ExtraTag {}
class OtherItem extends BaseItem implements ExtraTag {}
class Unrelated { use Marker; }
class_alias(BaseItem::class, 'ItemAlias');

function parentType(bAsEiTeM $item): RootTag { return $item; }
function intersection(RootTag&ExtraTag $item): ItemAlias { return $item; }
function alternative((RootTag&ExtraTag)|Unrelated $item): object { return $item; }
function traitType(Marker $item) {}

class Collection implements IteratorAggregate {
    public int $calls = 0;
    public function getIterator(int $offset = 7): Traversable {
        if (++$this->calls === 120) {
            throw new RuntimeException(static::class);
        }
        return new ArrayIterator([$offset => $this->calls % 2 ? new LeafItem : new OtherItem]);
    }
}
class SubCollection extends Collection {}
class YieldingCollection extends Collection {
    public function getIterator(int $offset = 8): Traversable {
        yield $offset => new LeafItem;
    }
}
foreach ([new SubCollection, new YieldingCollection] as $collection) {
    $sum = 0;
    for ($i = 0; $i < 160; ++$i) {
        try {
            foreach ($collection as $key => $item) {
                $sum += $key;
                if (alternative(intersection(parentType($item))) !== $item) {
                    echo "wrong identity\n";
                }
            }
        } catch (RuntimeException $e) {
            echo $e->getMessage(), "\n";
        }
    }
    var_dump($sum, $collection->calls);
}
var_dump(alternative(new Unrelated)::class);
foreach (['intersection' => new MiddleItem, 'parentType' => new Unrelated, 'traitType' => new BaseItem] as $fn => $item) {
    try {
        $fn($item);
    } catch (TypeError $e) {
        echo $fn, " rejected ", $item::class, "\n";
    }
}
