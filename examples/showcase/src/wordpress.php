<?php
require ROOT . '/vendor/johnpbloch/wordpress-core/wp-load.php';

if (PROJECT) {
    $args = [
        'post_type' => 'post', 'post_status' => 'publish', 'posts_per_page' => 20,
        'meta_key' => 'activity', 'meta_value' => FILTER, 'orderby' => 'ID', 'order' => 'DESC',
    ];
    if (isset($_GET['post'])) {
        if (!is_string($_GET['post']) || !ctype_digit($_GET['post']) || (int) $_GET['post'] < 1) {
            sendJson(['error' => 'Invalid post'], 400);
            return;
        }
        $args['p'] = (int) $_GET['post'];
    }
    $notes = new WP_Query($args);
    if (!$notes->have_posts()) {
        http_response_code(404);
    }
    load_template(__DIR__ . '/field-notes.php', true, ['notes' => $notes]);
    return;
}

sendJson(report($wp_version, function ($topic) {
    $query = new WP_Query([
        'post_type' => 'post', 'post_status' => 'publish', 'posts_per_page' => 20,
        'meta_key' => 'activity', 'meta_value' => $topic, 'orderby' => 'ID', 'order' => 'DESC',
    ]);
    return array_map(fn ($post) => [
        'title' => get_the_title($post), 'topic' => get_post_meta($post->ID, 'activity', true),
        'body' => $post->post_content,
    ], $query->posts);
}));
