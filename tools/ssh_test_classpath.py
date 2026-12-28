"""Shared classpath for the Android SSH loopback tests run on the host JDK."""
import os
from pathlib import Path


def ssh_classpath():
    override = os.environ.get('JSON_JAR')
    if override:
        jar = Path(override).expanduser().resolve()
        if not jar.is_file():
            raise SystemExit(f'JSON_JAR does not point to a file: {jar}')
    else:
        cache = Path(os.environ.get('GRADLE_USER_HOME', Path.home() / '.gradle'))
        directory = cache / 'caches/modules-2/files-2.1/org.json/json'
        jars = (p for p in directory.glob('*/*/json-*.jar')
                if p.is_file() and p.stem.removeprefix('json-').isdigit())
        jar = max(jars, key=lambda p: p.name, default=None)
        if jar is None:
            raise SystemExit('Missing org.json in Gradle cache. Set JSON_JAR to the local org.json JAR.')
    return os.pathsep.join(('libs/*', str(jar.resolve())))
