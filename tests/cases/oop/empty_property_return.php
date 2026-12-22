<?php
namespace {
    final class WorkQueue {
        public $items = [];
        public int $processed = 0;

        private function flush(): void {
            if (count($this->items) === 0) {
                return;
            }
            ++$this->processed;
        }

        public function run() {
            $this->flush();
            return $this->processed;
        }

        public function reversed() {
            if (0 === sizeof($this->items)) return 17;
            return 19;
        }

        public function wrongConstant() {
            if (count($this->items) === 1) return 31;
            return 37;
        }

        public function protectedReturn() {
            try {
                if (count($this->items) === 0) return 41;
                return 43;
            } finally {
                echo "finally\n";
            }
        }

        public function consume(): void {
            if (count($this->items) === 0) return;
            try {
                $call = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 1)[0];
                echo $call['class'], '::', $call['function'], ' ', func_num_args(), "\n";
                $value = $this->items[0];
                $this->items = [];
                if ($value < 0) throw new Exception('negative');
            } finally {
                echo "consume finished\n";
            }
        }
    }

    final class ObservableCount implements Countable {
        public function count(): int {
            echo "count called\n";
            return 0;
        }
    }

    $queue = new WorkQueue;
    foreach ([[], [], [1], [], new ObservableCount, [], false] as $items) {
        $queue->items = $items;
        try {
            var_dump($queue->run(), $queue->reversed(), $queue->wrongConstant(), $queue->protectedReturn());
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
    }
    foreach ([[1], [-1], [3]] as $items) {
        $queue->items = $items;
        try {
            $queue->consume();
        } catch (Exception $e) {
            echo $e->getMessage(), "\n";
        }
        var_dump($queue->items);
    }
    $alias =& $queue->items;
    foreach ([[], [2], []] as $alias) {
        var_dump($queue->run());
    }

    final class ObservedQueue {
        public array $items {
            get {
                echo "get called\n";
                return [];
            }
        }
        public function check() {
            if (count($this->items) === 0) return true;
            return false;
        }
    }

    $observed = new ObservedQueue;
    for ($i = 0; $i < 3; ++$i) var_dump($observed->check());
}

namespace LocalCount {
    function count($items) {
        echo "local count\n";
        return 1;
    }
    final class Queue {
        public array $items = [];
        public function check() {
            if (count($this->items) === 0) return true;
            return false;
        }
    }
    $queue = new Queue;
    for ($i = 0; $i < 3; ++$i) var_dump($queue->check());
}
