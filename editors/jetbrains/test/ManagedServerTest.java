package pdxtra;

import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.URI;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/** Exercise both cache layouts and the real download path without an IDE or compiler installation. */
public final class ManagedServerTest {
    private static String hash(String text) throws Exception {
        return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(text.getBytes()));
    }

    private static void check(boolean condition) {
        if (!condition) throw new AssertionError();
    }

    private static void rejected(ManagedServer server, String explicit) throws Exception {
        try {
            server.install(explicit);
            throw new AssertionError("Accepted invalid server");
        } catch (IOException expected) {
            // No failed transfer may publish even a partially correct executable.
            try (var paths = Files.list(server.matching().path().getParent())) {
                check(paths.noneMatch(path -> path.toString().endsWith(".part")));
            }
        }
    }

    public static void main(String[] args) throws Exception {
        var root = Path.of(args[0]);
        check(ManagedServer.target("Mac OS X", "x86_64") == null);
        check(ManagedServer.target("Windows 11", "aarch64") == null);
        check(ManagedServer.target("Linux", "amd64") == null);
        exercise(root, ManagedServer.target("Mac OS X", "aarch64"), "macos-arm64", "windows-x64", "pdx-lsp");
        exercise(root, ManagedServer.target("Windows 11", "amd64"), "windows-x64", "macos-arm64", "pdx-lsp.exe");
    }

    private static void exercise(Path root, String target, String expected, String other, String name) throws Exception {
        check(expected.equals(target));
        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        var url = URI.create("http://127.0.0.1:" + server.getAddress().getPort() + "/" + target);
        var old = ManagedServer.forTarget(root, target, url, hash(target + "-v1"), List.of());
        var next = ManagedServer.forTarget(root, target, url, hash(target + "-v2"), List.of(old.matching().sha256()));
        var incompatible = ManagedServer.forTarget(root, target, url, hash(target + "-v3"), List.of());
        var response = new AtomicReference<>(target + "-v1");
        var started = new CountDownLatch(1);
        var resume = new CountDownLatch(1);
        server.createContext("/" + target, exchange -> {
            try (exchange) {
                String body = response.get();
                if (body.equals("offline")) {
                    exchange.sendResponseHeaders(503, -1);
                    return;
                }
                exchange.sendResponseHeaders(200, body.length());
                if (body.equals("interrupt")) {
                    started.countDown();
                    resume.await(5, TimeUnit.SECONDS);
                }
                exchange.getResponseBody().write(body.getBytes());
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        });
        server.start();
        try {
            check(old.cached(null) == null);
            check(old.fallback() == null);
            check(old.matching().path().getFileName().toString().equals(name));
            old.install("");
            old.matching().verify();
            // A declined upgrade neither downloads nor starts the older executable.
            check(next.cached(null) == null);
            check(next.cached(next.fallback()).equals(old.matching()));
            check(incompatible.fallback() == null);
            for (String failure : List.of(other + "-v2", target + "-vX", target, "offline")) {
                response.set(failure);
                rejected(next, "");
                check(!Files.exists(next.matching().path()));
                check(next.fallback().equals(old.matching()));
            }

            response.set("interrupt");
            var interrupted = new AtomicReference<Exception>();
            var worker = new Thread(() -> {
                try {
                    next.install("");
                } catch (Exception error) {
                    interrupted.set(error);
                }
            });
            worker.start();
            check(started.await(5, TimeUnit.SECONDS));
            worker.interrupt();
            worker.join(5000);
            resume.countDown();
            check(interrupted.get() instanceof InterruptedException);
            check(!Files.exists(next.matching().path()));
            check(next.fallback().equals(old.matching()));

            response.set(target + "-v2");
            next.install("");
            next.matching().verify();
            Files.writeString(next.matching().path(), "modified");
            try {
                next.matching().verify();
                throw new AssertionError("Accepted modified cache");
            } catch (IOException expectedFailure) {
                check(next.fallback().equals(old.matching()));
            }
            rejected(next, next.matching().path().toString());
            check(Files.readString(next.matching().path()).equals("modified"));
            next.install("");
            next.matching().verify();
        } finally {
            resume.countDown();
            server.stop(0);
        }
        // Roll back while offline. A damaged previous release is never eligible.
        check(old.cached(null).equals(old.matching()));
        old.install("");
        old.matching().verify();
        rejected(incompatible, "");
        check(incompatible.fallback() == null);
        Files.writeString(old.matching().path(), "modified");
        check(next.fallback() == null);
        next.matching().verify();
        System.out.println("PASS " + target);
    }
}
