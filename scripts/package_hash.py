"""Streaming checksums for release archives, installed binaries and web assets."""
import hashlib


def sha256_files(paths):
    """Hash concatenated files in order without buffering entire assets."""
    digest = hashlib.sha256()
    for path in paths:
        with path.open('rb') as source:
            while block := source.read(256 * 1024):
                digest.update(block)
    return digest.hexdigest()


def sha256_file(path):
    return sha256_files([path])
