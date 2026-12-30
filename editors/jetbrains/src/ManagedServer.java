package pdxtra;

import java.io.IOException;
import java.net.URI;
import java.net.http.*;
import java.nio.file.*;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.Duration;
import java.util.HexFormat;
import java.util.List;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/** All hashes, including those eligible for offline use, come from the plugin. */
record ManagedServer(URI url, Copy matching, List<Copy> compatible) {
    record Copy(Path path, String sha256) {
        void verify() throws IOException {
            checkHash(path, sha256);
            if (!Files.isExecutable(path)) throw new IOException("Cannot execute " + path);
        }
    }

    static String target(String os, String arch) {
        if (os.equals("Mac OS X") && (arch.equals("aarch64") || arch.equals("arm64"))) return "macos-arm64";
        if (os.startsWith("Windows") && (arch.equals("amd64") || arch.equals("x86_64"))) return "windows-x64";
        return null;
    }

    static ManagedServer forTarget(Path cache, String target, URI url, String sha256, List<String> compatible) {
        var directory = cache.resolve(target);
        String name = target.equals("windows-x64") ? "pdx-lsp.exe" : "pdx-lsp";
        return new ManagedServer(url, new Copy(directory.resolve(sha256).resolve(name), sha256),
            compatible.stream().map(hash -> new Copy(directory.resolve(hash).resolve(name), hash)).toList());
    }

    // A missing match needs consent. Only a failed attempt enables a fallback.
    Copy cached(Copy fallback) {
        var copy = fallback == null ? matching : fallback;
        return Files.isRegularFile(copy.path()) ? copy : null;
    }

    Copy fallback() {
        for (var copy : compatible) {
            try {
                copy.verify();
                return copy;
            } catch (IOException ignored) {
                // Missing or modified. Try the next compatible release.
            }
        }
        return null;
    }

    private static void checkHash(Path path, String expected) throws IOException {
        if (!Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS)) throw new IOException("Missing " + path);
        MessageDigest digest;
        try {
            digest = MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException impossible) {
            throw new AssertionError(impossible);
        }
        try (var stream = Files.newInputStream(path)) {
            var buffer = new byte[65536];
            for (int n; (n = stream.read(buffer)) != -1;) digest.update(buffer, 0, n);
        }
        if (!HexFormat.of().formatHex(digest.digest()).equals(expected)) {
            throw new IOException("SHA-256 mismatch for pdx-lsp");
        }
    }

    void install(String explicit) throws IOException, InterruptedException {
        install(explicit, Duration.ofMinutes(2));
    }

    void install(String explicit, Duration timeout) throws IOException, InterruptedException {
        var path = matching.path();
        if (Files.exists(path)) {
            try {
                matching.verify();
                return;
            } catch (IOException invalid) {
                if (!explicit.isEmpty() && Files.exists(Path.of(explicit)) && Files.isSameFile(path, Path.of(explicit))) {
                    throw invalid;
                }
            }
        }
        Files.createDirectories(path.getParent());
        var temp = Files.createTempFile(path.getParent(), "download-", ".part");
        try (var client = HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NORMAL)
                .connectTimeout(Duration.ofSeconds(15)).build()) {
            download(client, temp, timeout);
            checkHash(temp, matching.sha256());
            if (Files.getFileStore(temp).supportsFileAttributeView("posix") && !temp.toFile().setExecutable(true, true)) {
                throw new IOException("Cannot make pdx-lsp executable");
            }
            if (Thread.interrupted()) throw new InterruptedException("Download interrupted");
            Files.move(temp, path, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } finally {
            Files.deleteIfExists(temp);
        }
    }

    private void download(HttpClient client, Path temp, Duration timeout) throws IOException, InterruptedException {
        // The request timeout alone can stop tracking the transfer once headers arrive.
        var transfer = client.sendAsync(HttpRequest.newBuilder(url).build(), HttpResponse.BodyHandlers.ofFile(temp));
        try {
            var response = transfer.get(timeout.toMillis(), TimeUnit.MILLISECONDS);
            if (response.statusCode() != 200) throw new IOException("HTTP " + response.statusCode());
        } catch (TimeoutException error) {
            transfer.cancel(true);
            throw new HttpTimeoutException("Server download timed out");
        } catch (InterruptedException error) {
            transfer.cancel(true);
            throw error;
        } catch (ExecutionException error) {
            if (error.getCause() instanceof IOException cause) throw cause;
            throw new IOException("Server download failed", error.getCause());
        }
    }
}
