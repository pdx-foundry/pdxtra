package pdxtra;

import com.twelvemonkeys.imageio.plugins.dds.DDSImageReaderSpi;
import com.twelvemonkeys.imageio.plugins.tga.TGAImageReaderSpi;
import java.awt.RenderingHints;
import java.awt.image.BufferedImage;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.net.URI;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.FileTime;
import java.util.Base64;
import java.util.LinkedHashMap;
import java.util.Locale;
import javax.imageio.ImageIO;
import javax.imageio.ImageReader;
import javax.imageio.stream.ImageInputStream;
import javax.imageio.stream.MemoryCacheImageInputStream;

/** Bounded cache of decoded thumbnails. Never register plugin readers globally in IDEA. */
final class TexturePreviews {
    record Preview(String url, int width, int height, int thumbnailWidth, int thumbnailHeight) {}
    private record Revision(Path path, Object key, long size, FileTime modified) {}
    private final LinkedHashMap<Revision, Preview> cache = new LinkedHashMap<>(32, 0.75f, true);

    // IDEA 261's adaptive documentation renderer loads image URLs directly.
    // Inline the bounded thumbnail so it never has to open a file or a network URL.
    private static Preview encode(BufferedImage image, int width, int height) throws IOException {
        var bytes = new ByteArrayOutputStream();
        ImageIO.write(image, "png", bytes);
        String url = "data:image/png;base64," + Base64.getEncoder().encodeToString(bytes.toByteArray());
        return new Preview(url, width, height, image.getWidth(), image.getHeight());
    }

    Preview load(String uri) {
        try {
            var source = URI.create(uri);
            if (!"file".equals(source.getScheme()) || source.getAuthority() != null) return null;
            var path = Path.of(source);
            var attrs = Files.readAttributes(path, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
            if (!attrs.isRegularFile() || attrs.size() > 64L * 1024 * 1024) return null;
            var revision = new Revision(path, attrs.fileKey(), attrs.size(), attrs.lastModifiedTime());
            synchronized (cache) {
                var previous = cache.get(revision);
                if (previous != null) return previous;
            }
            var preview = decode(path);
            if (preview != null) {
                synchronized (cache) {
                    cache.put(revision, preview);
                    if (cache.size() > 32) cache.pollFirstEntry();
                }
            }
            return preview;
        } catch (IOException | RuntimeException ignored) {
            // Unsupported, corrupt or concurrently replaced files still get a caption.
            return null;
        }
    }

    private static Preview decode(Path path) throws IOException {
        String name = path.getFileName().toString();
        String extension = name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        try (var input = Files.newInputStream(path, LinkOption.NOFOLLOW_LINKS);
             var stream = new MemoryCacheImageInputStream(input)) {
            var reader = reader(extension, stream);
            if (reader == null) return null;
            try {
                reader.setInput(stream, true, true);
                int width = reader.getWidth(0);
                int height = reader.getHeight(0);
                if (width <= 0 || height <= 0 || width > 16384 || height > 16384
                        || (long) width * height > 16_777_216) return null;
                var original = reader.read(0);
                double scale = Math.min(480.0 / width, 240.0 / height);
                if (scale >= 1) return encode(original, width, height);
                var thumb = new BufferedImage(Math.max(1, (int) Math.round(width * scale)),
                    Math.max(1, (int) Math.round(height * scale)), BufferedImage.TYPE_INT_ARGB);
                var graphics = thumb.createGraphics();
                try {
                    graphics.setRenderingHint(RenderingHints.KEY_INTERPOLATION, RenderingHints.VALUE_INTERPOLATION_BICUBIC);
                    graphics.drawImage(original, 0, 0, thumb.getWidth(), thumb.getHeight(), null);
                } finally {
                    graphics.dispose();
                }
                return encode(thumb, width, height);
            } finally {
                reader.dispose();
            }
        }
    }

    private static ImageReader reader(String extension, ImageInputStream input) throws IOException {
        return switch (extension) {
            case "dds" -> {
                // The decoder allocates a dimension table while reading the header.
                input.setByteOrder(ByteOrder.LITTLE_ENDIAN);
                input.seek(28);
                long levels = input.readUnsignedInt();
                input.seek(0);
                if (levels > 32) yield null;
                yield new DDSImageReaderSpi().createReaderInstance(null);
            }
            case "tga" -> new TGAImageReaderSpi().createReaderInstance(null);
            case "png", "jpg", "jpeg", "gif", "bmp" -> {
                var readers = ImageIO.getImageReadersByFormatName(extension);
                yield readers.hasNext() ? readers.next() : null;
            }
            default -> null;
        };
    }
}
