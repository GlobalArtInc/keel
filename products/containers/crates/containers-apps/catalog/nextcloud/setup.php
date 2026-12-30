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

function keel_tell(string $text): void
{
    foreach (['KEEL_ADMIN_PASSWORD', 'KEEL_DB_PASSWORD'] as $name) {
        $secret = (string) getenv($name);
        if ($secret !== '') {
            $text = str_replace($secret, '***', $text);
        }
    }
    fwrite(STDERR, "keel: $text\n");
}

if (posix_geteuid() === 0) {
    $account = posix_getpwnam('www-data');
    if ($account === false
        || !posix_initgroups('www-data', $account['gid'])
        || !posix_setgid($account['gid'])
        || !posix_setuid($account['uid'])) {
        keel_tell('the rights of root could not be dropped');
        exit(1);
    }
}

$domain = keel_value('KEEL_DOMAIN');
chdir('/var/www/html');
define('OC_CONSOLE', 1);

try {
    require_once '/var/www/html/lib/versioncheck.php';
    require_once '/var/www/html/lib/base.php';

    $config = \OCP\Server::get(\OC\SystemConfig::class);
    if (!$config->getValue('installed', false)) {
        $errors = \OCP\Server::get(\OC\Setup::class)->install([
            'dbtype' => 'mysql',
            'dbhost' => 'db',
            'dbname' => 'nextcloud',
            'dbuser' => 'nextcloud',
            'dbpass' => keel_value('KEEL_DB_PASSWORD'),
            'adminlogin' => keel_value('KEEL_ADMIN_LOGIN'),
            'adminpass' => keel_value('KEEL_ADMIN_PASSWORD'),
            'adminemail' => keel_value('KEEL_ADMIN_EMAIL'),
            'directory' => '/var/www/html/data',
            'trusted_domains' => [$domain],
            'passwordsalt' => null,
            'secret' => null,
        ]);
        if (count($errors) > 0) {
            foreach ($errors as $error) {
                keel_tell(is_array($error) ? (string) $error['error'] : (string) $error);
            }
            exit(1);
        }
        \OCP\Server::get(\OCP\IConfig::class)->setSystemValue('files.chunked_upload.max_size', 50 * 1024 * 1024);
    }
    $done = (bool) $config->getValue('installed', false);
} catch (\Throwable $error) {
    keel_tell(get_class($error) . ': ' . $error->getMessage());
    exit(1);
}
