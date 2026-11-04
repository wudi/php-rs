<?php
// zend_eval_const_expr folds a constant class expression; a non-string
// constant is rejected before the member name is even considered
const B = []::{A};
