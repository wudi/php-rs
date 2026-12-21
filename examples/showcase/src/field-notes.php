<?php
$notes = $args['notes'];
$single = isset($_GET['post']);
projectHeader(get_bloginfo('version'));
?>
<?php if ($single): ?>
  <a class="back" href="/projects/wordpress/">← All field notes</a>
<?php endif ?>
<?php if (!$notes->have_posts()): ?>
  <p>We could not find this field note.</p>
<?php endif ?>
<div class="<?= $single ? 'story' : 'journal' ?>">
  <?php while ($notes->have_posts()): $notes->the_post(); ?>
    <article>
      <small><?= esc_html(get_post_meta(get_the_ID(), 'activity', true)) ?></small>
      <h2><a href="?post=<?= get_the_ID() ?>"><?= esc_html(get_the_title()) ?></a></h2>
      <?php if ($single): ?>
        <?= wpautop(esc_html(get_the_content())) ?>
      <?php else: ?>
        <p><?= esc_html(wp_trim_words(get_the_content(), 18, '…')) ?></p>
        <a class="read" href="?post=<?= get_the_ID() ?>">Read story →</a>
      <?php endif ?>
    </article>
  <?php endwhile ?>
</div>
<?php projectFooter(); ?>
