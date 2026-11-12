<?php
//-=-=-=-
// Test Bcrypt
var_dump(password_get_info('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y'));
// Test Bcrypt Cost
var_dump(password_get_info('$2y$11$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y'));
// Test Bcrypt Invalid Length
var_dump(password_get_info('$2y$11$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100'));
// Test Non-Bcrypt
var_dump(password_get_info('$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));

// Valid cost boundaries
$suffix = 'MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y';
foreach ([4, 31] as $cost) {
	$info = password_get_info('$2y$' . sprintf('%02d', $cost) . '$' . $suffix);
	printf("valid %d: %s, cost %d\n", $cost, $info['algoName'], $info['options']['cost']);
}

// Invalid cost grammar and range
$invalidHashes = [
	'non-digit' => '$2y$a0$' . $suffix,
	'malformed separator' => '$2y$10x' . $suffix,
	'below range' => '$2y$03$' . $suffix,
	'above range' => '$2y$32$' . $suffix,
	'missing separator' => '$2y$' . str_repeat('9', 56),
];
foreach ($invalidHashes as $description => $hash) {
	$info = password_get_info($hash);
	printf("%s: %s, options %d\n", $description, $info['algoName'], count($info['options']));
}

echo "OK!";
?>
