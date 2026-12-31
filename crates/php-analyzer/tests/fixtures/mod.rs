//! The parser can consume these bytes directly. Indexing and LSP benchmarks
//! use the same inputs in an isolated project, including its vendor directory.
pub const FILES: &[(&str, &str)] = &[
    (
        "index.php",
        r#"<?php

declare(strict_types=1);

require __DIR__ . '/src/Service.php';

use App\Controller\UserController;

$controller = new UserController();
echo $controller->show(7), PHP_EOL;
"#,
    ),
    (
        "src/Controller/UserController.php",
        r#"<?php

namespace App\Controller;

use App\Enum\Status;
use App\Model\User;
use App\Service as Svc;

class UserController
{
    public function show(int $id): string
    {
        $service = new Svc(new User('bob'));
        $status = Status::Active;
        return $service->run($id) . $status->label();
    }
}
"#,
    ),
    (
        "src/Enum/Status.php",
        r#"<?php

namespace App\Enum;

enum Status: string
{
    case Active = 'active';
    case Disabled = 'disabled';

    public function label(): string
    {
        return ucfirst($this->value);
    }
}
"#,
    ),
    (
        "src/Model/Base.php",
        r#"<?php

namespace App\Model;

abstract class Base
{
    protected int $id = 0;

    public function id(): int
    {
        return $this->id;
    }
}
"#,
    ),
    (
        "src/Model/User.php",
        r#"<?php

namespace App\Model;

class User extends Base implements \JsonSerializable
{
    public function __construct(private string $name = 'anonymous')
    {
    }

    public function name(): string
    {
        return $this->name;
    }

    public function jsonSerialize(): array
    {
        return ['name' => $this->name];
    }
}
"#,
    ),
    (
        "src/Service.php",
        r#"<?php

declare(strict_types=1);

namespace App;

use App\Model\User;
use App\Support\Helper;

class Service
{
    use Helper;

    public function __construct(private readonly User $user)
    {
    }

    public function run(int $id): string
    {
        $label = $this->helperLabel($id);
        return $this->user->name() . $label;
    }

    private function helperLabel(int $id): string
    {
        return sprintf('#%d', $id);
    }
}
"#,
    ),
    (
        "src/Support/Helper.php",
        r#"<?php

namespace App\Support;

trait Helper
{
    public function help(): string
    {
        return 'help';
    }
}
"#,
    ),
    (
        "vendor/acme/lib/src/Acme.php",
        r#"<?php

namespace Acme;

class Acme
{
    public function ping(): void
    {
    }
}
"#,
    ),
    (
        "vendor/acme/lib/src/functions.php",
        r#"<?php

namespace Acme;

function acme_ping(): void
{
}
"#,
    ),
];

fn write_project(root: &std::path::Path) -> std::io::Result<()> {
    for (path, source) in FILES {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, source)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_project(dir.path()).unwrap();
    dir
}

// The optional LSP benchmark compiles this module as a standalone exporter.
#[cfg(not(test))]
fn main() -> std::io::Result<()> {
    let directory = std::env::args_os().nth(1).expect("project directory");
    write_project(std::path::Path::new(&directory))
}
