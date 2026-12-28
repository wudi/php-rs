<?php
declare(strict_types=1);

class Parcel {
    public function __construct(public int $id) {}
    public function __destruct() {
        if ($this->id === -1) {
            echo "release\n";
            throw new RuntimeException("replaced");
        }
    }
}
class ExpressParcel extends Parcel {}

class Inbox {
    public int $writes = 0;
    public int $last {
        set {
            ++$this->writes;
            $this->last = $value;
        }
    }
    public Parcel $item {
        set (mixed $value) {
            // A different setter must still run on the same receiver.
            $this->last = $value instanceof Parcel ? $value->id : 0;
            if (is_int($value)) $value = new Parcel($value);
            if ($value === 'alias') {
                $other = new Parcel(42);
                $value =& $other;
            }
            $this->item = $value;
        }
    }

    public function put(mixed $item): int {
        $this->item = $item;
        return $this->item->id;
    }
}

function deliver(Inbox $inbox, mixed $item): string {
    return sprintf("%d/%d/%d", $inbox->put($item), $inbox->last, $inbox->writes);
}

for ($i = 0; $i < 120; ++$i) {
    $inbox = new Inbox;
    $result = deliver($inbox, new Parcel($i));
}
echo $result, "\n";
foreach ([new ExpressParcel(3), 7, 'alias', null, new stdClass, -1, 11, 12] as $item) {
    try {
        echo deliver($inbox, $item), "\n";
    } catch (Throwable $e) {
        echo $e::class, ' ', $inbox->item->id, ' ', $inbox->writes, "\n";
    }
}
