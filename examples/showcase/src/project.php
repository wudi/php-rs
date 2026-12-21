<?php
const PROJECTS = [
    'laravel' => ['Laravel', 'Order history'],
    'wordpress' => ['WordPress', 'Field Notes'],
    'yii' => ['Yii', 'Warehouse inventory'],
    'symfony' => ['Symfony', 'Delivery times'],
    'codeigniter' => ['CodeIgniter', 'Workshop registration'],
    'redis' => ['Redis', 'Best sellers'],
];

function projectEscape($value): string
{
    return htmlspecialchars((string) $value, ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8');
}

function projectHeader(string $version): void
{
    [$name, $title] = PROJECTS[DEMO];
    ?>
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title><?= $title ?> · <?= $name ?> on php-rs</title>
  <link rel="icon" href="/icons/<?= DEMO ?>.svg">
  <link rel="stylesheet" href="/style.css">
  <link rel="stylesheet" href="/project.css">
</head>
<body class="project <?= DEMO ?>">
  <header>
    <div class="wrap bar">
      <a href="/projects/<?= DEMO ?>/" class="identity">
        <img src="/icons/<?= DEMO ?>.svg" alt="" width="30" height="30">
        <?= $name ?> <span>v<?= projectEscape($version) ?></span>
      </a>
      <nav><a href="/<?= DEMO ?>/">Inspect data</a><a href="/">All examples</a></nav>
    </div>
  </header>
  <main class="wrap">
    <h1><?= $title ?></h1>
    <nav class="categories" aria-label="Filter results">
      <?php foreach (['', ...FILTERS[DEMO]] as $option): ?>
        <a href="/projects/<?= DEMO ?>/<?= $option ? '?filter=' . rawurlencode($option) : '' ?>"
           <?= FILTER === $option ? 'aria-current="page"' : '' ?>><?= projectEscape($option ?: 'All') ?></a>
      <?php endforeach ?>
    </nav>
    <?php
}

function projectFooter(): void
{
    ?>
  </main>
  <footer class="wrap">Powered by php-rs <a href="/runtime/">Runtime details →</a></footer>
</body>
</html>
    <?php
}

function projectHtml(array $data): string
{
    $rows = $data['rows'];
    $summary = match (DEMO) {
        'laravel' => ['Orders' => count($rows), 'Units ordered' => array_sum(array_column($rows, 'quantity'))],
        'yii' => ['Products' => count($rows), 'Units in stock' => array_sum(array_column($rows, 'stock'))],
        'symfony' => ['Routes' => count($rows), 'Delivered orders' => array_sum(array_column($rows, 'deliveries'))],
        'codeigniter' => ['Workshops' => count($rows), 'Open spots' => array_sum(array_column($rows, 'spots_left'))],
        'redis' => ['Products' => count($rows), 'Units sold' => array_sum(array_column($rows, 'units_sold'))],
    };
    ob_start();
    projectHeader($data['version']);
    ?>
    <div class="totals">
      <?php foreach ($summary as $label => $value): ?>
        <span><?= $label ?> <strong><?= $value ?></strong></span>
      <?php endforeach ?>
    </div>
    <div class="panel scroll">
      <table>
        <thead><tr>
          <?php foreach (array_keys($rows[0] ?? []) as $key): ?>
            <?php $labels[$key] = $key === 'sku' ? 'SKU' : ucfirst(str_replace('_', ' ', $key)); ?>
            <th scope="col"><?= projectEscape($labels[$key]) ?></th>
          <?php endforeach ?>
        </tr></thead>
        <tbody>
          <?php foreach ($rows as $row): ?>
            <tr>
              <?php foreach ($row as $key => $value): ?>
                <td data-label="<?= projectEscape($labels[$key]) ?>"><?= projectEscape($value) ?></td>
              <?php endforeach ?>
            </tr>
          <?php endforeach ?>
        </tbody>
      </table>
    </div>
    <?php
    projectFooter();
    return ob_get_clean();
}
