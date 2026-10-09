<?php try { try { throw new Exception("i"); } finally { echo "fin
"; } } catch (Exception $e) { echo "c: ", $e->getMessage(), "
"; }