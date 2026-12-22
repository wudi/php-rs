<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
function is_utf8_charset($blog_charset = null) { return true; }
function get_option($option, $default = false) { return $option === 'blog_charset' ? 'UTF-8' : $default; }
// Recent HTML processors call wp_has_noncharacters() when editing attributes.
$utf8 = $corpora . '/wordpress/wp-includes/utf8.php';
if (is_file($utf8)) {
    require $utf8;
}
require $corpora . '/wordpress/wp-includes' . '/plugin.php';
require $corpora . '/wordpress/wp-includes' . '/formatting.php';
require $corpora . '/wordpress/wp-includes' . '/kses.php';
require $corpora . '/wordpress/wp-includes' . '/html-api/class-wp-html-attribute-token.php';
require $corpora . '/wordpress/wp-includes' . '/html-api/class-wp-html-span.php';
require $corpora . '/wordpress/wp-includes' . '/html-api/class-wp-html-text-replacement.php';
require $corpora . '/wordpress/wp-includes' . '/html-api/class-wp-html-decoder.php';
require $corpora . '/wordpress/wp-includes' . '/html-api/class-wp-html-tag-processor.php';

// Real WordPress HTML5 Tag Processor + WP_Hook filter chain
$html = '<div class="post" data-id="42"><h2 class="title">Hello &amp; Welcome</h2>'
      . str_repeat('<p class="body"><a href="https://example.com/item" target="_blank">Read more</a> <span class="tag">php</span></p>', 15)
      . '</div>';

$hook = new WP_Hook();
$hook->add_filter('the_content', fn(string $s) => str_replace('Read more', 'Continue', $s), 10, 1);
$hook->add_filter('the_content', fn(string $s) => $s . '<!-- rendered -->', 20, 1);

$iterations = max(1, (int)($argv[1] ?? 150));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $tag_count = 0;
    $out_len = 0;
    for ($i = 0; $i < $iterations; $i++) {
        $p = new WP_HTML_Tag_Processor($html);
        while ($p->next_tag()) {
            $tag_count++;
            if ($p->get_tag() === 'A') {
                $p->set_attribute('rel', 'noopener noreferrer');
            }
        }
        $updated = $hook->apply_filters($p->get_updated_html(), []);
        $out_len += strlen($updated);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, "$tag_count:$out_len"));
