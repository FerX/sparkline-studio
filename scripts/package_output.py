"""Install a verified package directory and its optional adjacent manifest."""
import shutil


def install_outputs(pairs):
    """Serialize writers to one destination and restore previous outputs on failure."""
    destination = pairs[0][1]
    backup = destination.with_name(f".{destination.name}.sparkline-install")
    for staged, _ in pairs:
        staged.lstat()
    try:
        backup.mkdir()
    except FileExistsError as error:
        raise FileExistsError(
            f"Package installation already in progress or awaiting recovery: {backup}"
        ) from error

    saved = []
    installed = []
    try:
        for _, output in pairs:
            if output.exists() or output.is_symlink():
                previous = backup / output.name
                saved.append((previous, output))
                output.replace(previous)
        for staged, output in pairs:
            installed.append((output, staged))
            staged.replace(output)
    except (OSError, KeyboardInterrupt) as install_error:
        try:
            for output, staged in reversed(installed):
                if not staged.exists() and not staged.is_symlink():
                    output.replace(staged)
            for previous, output in saved:
                if previous.exists() or previous.is_symlink():
                    previous.replace(output)
        except (OSError, KeyboardInterrupt) as error:
            raise RuntimeError(f"Package rollback failed. Inspect previous outputs in {backup}") from error
        try:
            backup.rmdir()
        except OSError as error:
            install_error.add_note(f"Previous outputs restored. Could not remove {backup}: {error}")
        raise

    try:
        shutil.rmtree(backup)
    except OSError as error:
        raise RuntimeError(f"Package installed. Previous output cleanup failed at {backup}") from error
