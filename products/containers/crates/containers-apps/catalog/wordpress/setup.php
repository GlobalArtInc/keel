<?php

ini_set('zend.exception_ignore_args', '1');

$done = false;
register_shutdown_function(static function () use (&$done): void {
    if (!$done) {
        fwrite(STDERR, "keel: the installation did not finish\n");
        exit(1);
    }
});

function keel_value(string $name): string
{
    $value = getenv($name);
    if ($value === false || $value === '') {
        fwrite(STDERR, "keel: $name is not set\n");
        exit(1);
    }
    return $value;
}

function wp_new_blog_notification(): void
{
}

function keel_has_administrator(): bool
{
    $user = get_user_by('login', keel_value('KEEL_ADMIN_LOGIN'));
    return $user !== false && in_array('administrator', $user->roles, true);
}

if (posix_geteuid() === 0) {
    $account = posix_getpwnam('www-data');
    if ($account === false
        || !posix_initgroups('www-data', $account['gid'])
        || !posix_setgid($account['gid'])
        || !posix_setuid($account['uid'])) {
        fwrite(STDERR, "keel: the rights of root could not be dropped\n");
        exit(1);
    }
}

$domain = keel_value('KEEL_DOMAIN');
chdir('/var/www/html');
define('WP_INSTALLING', true);
define('WP_SITEURL', 'https://' . $domain);
$_SERVER['HTTP_HOST'] = $domain;
$_SERVER['HTTPS'] = 'on';

require '/var/www/html/wp-load.php';
require_once ABSPATH . 'wp-admin/includes/upgrade.php';

if (!is_blog_installed() || !keel_has_administrator()) {
    wp_install(
        (string) getenv('KEEL_TITLE'),
        keel_value('KEEL_ADMIN_LOGIN'),
        keel_value('KEEL_ADMIN_EMAIL'),
        true,
        '',
        wp_slash(keel_value('KEEL_ADMIN_PASSWORD'))
    );
    if (!keel_has_administrator()) {
        fwrite(STDERR, "keel: the administrator was not created\n");
        exit(1);
    }
}

$done = is_blog_installed();
