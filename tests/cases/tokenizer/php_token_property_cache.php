<?php
class DerivedToken extends PhpToken
{
    public string $observed {
        get => strtoupper($this->text);
    }

    public function __get(string $name): mixed
    {
        return "missing $name";
    }
}

function token_properties(PhpToken $token): array
{
    return [$token->id, $token->text, isset($token->text), $token->missing ?? null];
}

function set_token_id(PhpToken $token, int $id): void
{
    $token->id = $id;
}

$token = new PhpToken(10, 'plain');
[$derived] = DerivedToken::tokenize('<?php echo 1;');
for ($i = 0; $i < 80; ++$i) {
    set_token_id($token, $i);
    token_properties($token);
    token_properties($derived);
}
$ref =& $derived->id;
set_token_id($derived, 20);
var_dump($ref, token_properties($token), token_properties($derived), $derived->missing, $derived->observed);
$ref = 21;
var_dump(token_properties($derived));
$derived->text = 'rewritten';
token_properties($derived);
unset($derived->text);
var_dump(isset($derived->text), token_properties($derived));
