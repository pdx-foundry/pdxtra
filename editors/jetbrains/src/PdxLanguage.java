package pdxtra;

import com.intellij.lang.Language;
import com.intellij.openapi.fileTypes.LanguageFileType;
import com.intellij.openapi.util.IconLoader;
import javax.swing.Icon;

public final class PdxLanguage extends Language {
    public static final PdxLanguage INSTANCE = new PdxLanguage();

    private PdxLanguage() { super("PDXtra"); }

    public static final class Game extends Language {
        public static final Game INSTANCE = new Game();

        private Game() { super(PdxLanguage.INSTANCE, "PDXtraGame"); }

        public String getDisplayName() { return "Paradox game script"; }
    }

    public static final class FileType extends LanguageFileType {
        public static final FileType INSTANCE = new FileType();

        private FileType() { super(PdxLanguage.INSTANCE); }

        public String getName() { return "PDXtra"; }
        public String getDescription() { return "PDXtra script"; }
        public String getDefaultExtension() { return "pdx"; }
        public Icon getIcon() { return IconLoader.getIcon("/icons/pdx.svg", getClass()); }
    }
}
