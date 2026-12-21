<?php
require __DIR__ . '/common.php';

$db = database();
$db->exec('CREATE TABLE IF NOT EXISTS products (
    id INT PRIMARY KEY, name VARCHAR(64), category VARCHAR(16), price INT, stock INT, warehouse VARCHAR(16)
)');
$db->exec('CREATE TABLE IF NOT EXISTS orders (
    id INT PRIMARY KEY, product_id INT, quantity INT, city VARCHAR(16), status VARCHAR(16),
    carrier VARCHAR(32), transit_hours INT, FOREIGN KEY(product_id) REFERENCES products(id)
)');
$db->exec('CREATE TABLE IF NOT EXISTS workshops (
    id INT PRIMARY KEY, title VARCHAR(64), city VARCHAR(16), level VARCHAR(16), enrolled INT, capacity INT
)');

// Keep fixture IDs stable when upgrading an existing volume to the English dataset.
$db->beginTransaction();
$product = $db->prepare('INSERT INTO products VALUES (?, ?, ?, ?, ?, ?) AS seed
    ON DUPLICATE KEY UPDATE name=seed.name, category=seed.category, warehouse=seed.warehouse');
$order = $db->prepare('INSERT INTO orders VALUES (?, ?, ?, ?, ?, ?, ?) AS seed
    ON DUPLICATE KEY UPDATE city=seed.city, status=seed.status, carrier=seed.carrier');
$workshop = $db->prepare('INSERT INTO workshops VALUES (?, ?, ?, ?, ?, ?) AS seed
    ON DUPLICATE KEY UPDATE title=seed.title, city=seed.city, level=seed.level');
$cities = ['Portland', 'Denver', 'Seattle', 'Boise', 'Bend', 'Boulder'];
$products = [
    ['Ridgeline Duo Tent', 'Camping', 1299], ['Down Sleeping Bag', 'Camping', 599],
    ['Folding Lantern', 'Camping', 159], ['Beech Camp Table', 'Camping', 469],
    ['Stargazer Tarp', 'Camping', 799], ['Pocket Stove', 'Camping', 329],
    ['Trail Pack 32L', 'Hiking', 699], ['Carbon Trekking Poles', 'Hiking', 389],
    ['Quick-Dry Sun Hat', 'Hiking', 129], ['Aurora Headlamp', 'Hiking', 249],
    ['Canyon Trail Shoes', 'Hiking', 869], ['Titanium Bottle', 'Hiking', 189],
    ['Aero Helmet', 'Cycling', 499], ['Waterproof Frame Bag', 'Cycling', 269],
    ['Front Bike Light', 'Cycling', 219], ['Full-Finger Gloves', 'Cycling', 139],
    ['Mountain Bike Pedals', 'Cycling', 369], ['Folding Multi-Tool', 'Cycling', 99],
];
foreach ($products as $i => [$name, $category, $price]) {
    $product->execute([$i + 1, $name, $category, $price, ($i * 37 + 9) % 113, $cities[$i % 3]]);
}
for ($i = 0; $i < 96; $i++) {
    $order->execute([81001 + $i, ($i * 7 + intdiv($i, 11)) % 18 + 1, $i % 4 + 1,
        $cities[($i + intdiv($i, 4)) % 6], ['Processing', 'In transit', 'Delivered'][($i + intdiv($i, 7)) % 3],
        ['Summit Express', 'Cedar Freight', 'North Parcel'][intdiv($i, 3) % 3], ($i * 11) % 57 + 5]);
}
foreach (['Camp Setup', 'Backcountry Navigation', 'Forest Trail Ride', 'Ultralight Hiking', 'Mountain Photography', 'Creekside Camping'] as $i => $title) {
    foreach (['Beginner', 'Intermediate', 'Advanced'] as $j => $level) {
        $workshop->execute([1 + $i * 3 + $j, $title, $cities[($i + $j) % 6], $level,
            ($i * 7 + $j * 5) % 16 + 4, 20 + $j * 4]);
    }
}
$db->commit();

$_SERVER['HTTP_HOST'] = 'examples.php-rs.com';
$_SERVER['REQUEST_URI'] = '/wordpress/';
$_SERVER['SERVER_PROTOCOL'] = 'HTTP/1.1';
define('WP_INSTALLING', true);
require ROOT . '/vendor/johnpbloch/wordpress-core/wp-load.php';
require_once ABSPATH . 'wp-admin/includes/upgrade.php';
if (!is_blog_installed()) {
    add_filter('pre_wp_mail', '__return_true');
    wp_install('Field Notes', 'editor', 'editor@example.invalid', false, '', bin2hex(random_bytes(32)));
}
update_option('blogname', 'Field Notes');
$articles = [
    ['Camping', 'Finding shelter on a windy ridge',
        'Look for a natural windbreak and check where rainwater will drain. Pitch the tent with its door facing away from the wind and leave a clear path to the cooking area.'],
    ['Camping', 'A weekend kitchen for two',
        'One pot, two nesting cups and a lunch box with a tight lid covered every meal on our last trip. We packed the ingredients in portions and carried the scraps home in the same box.'],
    ['Camping', 'Breaking camp after a damp night',
        'Open the vents as soon as you wake up and spread the sleeping bags out over breakfast. If the fly is still wet when you leave, pack it separately and hang it up at home.'],
    ['Hiking', 'Getting the weight off your shoulders',
        'Keep water and other heavy items close to your back. Tighten the hip belt before adjusting the shoulder straps, then stop after the first mile to check for pressure points.'],
    ['Hiking', 'Blue hour above the tree line',
        'We reached the ridge half an hour before sunset. On the way up we marked the turnoff for the descent, so we could enjoy the last light without rushing to find the trail.'],
    ['Hiking', 'A walk through the cedars after rain',
        'The stone steps were slick with moss. We shortened our stride and tested each step with a trekking pole, staying on the trail to protect the new growth along its edges.'],
    ['Cycling', 'A riverside loop from the old pier',
        'Start at the old pier, ride through two stands of redwoods and refill your bottles under the bridge. Save some energy for the headwind on the final eight miles.'],
    ['Cycling', 'A quieter drivetrain',
        'Wipe dust off the chain before applying a drop of lubricant to each roller. Turn the cranks a few times to work the oil in, then wipe off the excess with a clean rag.'],
    ['Cycling', 'A repair kit for gravel rides',
        'Pack a spare tube, tire levers, a compact pump and a multi-tool in the order you expect to use them. A scrap of cloth around the tools keeps them quiet on gravel.'],
];
foreach ($articles as $i => [$topic, $title, $body]) {
    $slug = 'field-notes-' . ($i + 1);
    $post = get_page_by_path($slug, OBJECT, 'post');
    if (!$post || $post->post_title !== $title || $post->post_content !== $body) {
        $id = wp_insert_post([
            'ID' => $post ? $post->ID : 0,
            'post_type' => 'post', 'post_status' => 'publish', 'post_author' => 1,
            'post_name' => $slug, 'post_title' => $title, 'post_content' => $body,
            'meta_input' => ['activity' => $topic],
        ], true);
        if (is_wp_error($id)) {
            throw new RuntimeException($id->get_error_message());
        }
    }
}
echo "Showcase data ready\n";
