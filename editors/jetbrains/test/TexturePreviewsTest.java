package pdxtra;

import java.awt.image.BufferedImage;
import java.io.ByteArrayInputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Base64;
import javax.imageio.ImageIO;

/** Check that cache hits, damaged files and file replacements need no IDE restart. */
public final class TexturePreviewsTest {
    private static void check(boolean condition) {
        if (!condition) throw new AssertionError();
    }

    public static void main(String[] args) throws Exception {
        var cache = new TexturePreviews();
        var path = Path.of(args[0]).resolve("test image.png");
        String uri = path.toUri().toString();
        check(cache.load(uri) == null);
        check(cache.load("https://example.invalid/icon.png") == null);
        ImageIO.write(new BufferedImage(1200, 400, BufferedImage.TYPE_INT_ARGB), "png", path.toFile());
        var large = cache.load(uri);
        check(large.width() == 1200 && large.height() == 400);
        check(large.thumbnailWidth() == 480 && large.thumbnailHeight() == 160);
        var bytes = Base64.getDecoder().decode(large.url().substring("data:image/png;base64,".length()));
        var image = ImageIO.read(new ByteArrayInputStream(bytes));
        check(image.getWidth() == 480 && image.getHeight() == 160 && image.getRGB(0, 0) == 0);
        check(cache.load(uri) == large);
        ImageIO.write(new BufferedImage(20, 30, BufferedImage.TYPE_INT_RGB), "png", path.toFile());
        var small = cache.load(uri);
        check(small.thumbnailWidth() == 20 && small.thumbnailHeight() == 30);
        Files.writeString(path, "invalid");
        check(cache.load(uri) == null);
        var broken = path.resolveSibling("broken.dds");
        Files.write(broken, new byte[128]);
        check(cache.load(broken.toUri().toString()) == null);
    }
}
