package pdxtra;

import com.intellij.extapi.psi.ASTWrapperPsiElement;
import com.intellij.extapi.psi.PsiFileBase;
import com.intellij.lang.ASTNode;
import com.intellij.lang.Language;
import com.intellij.lang.ParserDefinition;
import com.intellij.lang.PsiParser;
import com.intellij.lexer.Lexer;
import com.intellij.openapi.fileTypes.FileType;
import com.intellij.openapi.project.Project;
import com.intellij.psi.FileViewProvider;
import com.intellij.psi.PsiElement;
import com.intellij.psi.PsiFile;
import com.intellij.psi.tree.IElementType;
import com.intellij.psi.tree.IFileElementType;
import com.intellij.psi.tree.TokenSet;

import static pdxtra.PdxLexer.*;

/** PSI for the two script dialects. The compiler supplies all diagnostics. */
public class PdxParser implements ParserDefinition {
    static final IElementType ENTRY = type("Entry");
    static final IElementType KEY = type("Key");
    static final IElementType SCALAR = type("Scalar");
    static final IElementType BLOCK = type("Block");
    static final IElementType HEADED_BLOCK = type("HeadedBlock");
    static final IElementType MARKER = type("RegistryMarker");
    static final IElementType CAST = type("ScopeCast");
    static final IElementType REGION = type("Region");
    static final IElementType RAW_REGION = type("RawRegion");
    static final IElementType FUNCTION = type("Function");
    static final IElementType SCOPE_LIST = type("ScopeList");
    static final IElementType SCOPE_SLOT = type("ScopeSlot");
    static final IElementType SCOPE_UNION = type("ScopeUnion");
    static final IElementType PARAMETERS = type("ParameterList");
    static final IElementType PARAMETER = type("Parameter");
    static final IElementType TYPE = type("Type");
    static final IElementType TYPE_ARGUMENTS = type("TypeArguments");
    static final IElementType INCOMPLETE = type("Error");

    private final IFileElementType fileType;

    public PdxParser() {
        this(PdxLanguage.INSTANCE);
    }

    private PdxParser(Language language) {
        fileType = new IFileElementType(language);
    }

    /** Game scripts share native editing but only .pdx recognizes augmented declarations. */
    public static final class Game extends PdxParser {
        public Game() { super(PdxLanguage.Game.INSTANCE); }
    }

    @Override public Lexer createLexer(Project project) { return new PdxLexer(); }
    @Override public IFileElementType getFileNodeType() { return fileType; }
    @Override public TokenSet getCommentTokens() { return TokenSet.create(COMMENT, SEMICOLON); }
    @Override public TokenSet getStringLiteralElements() { return TokenSet.create(STRING); }

    @Override
    public PsiFile createFile(FileViewProvider provider) {
        return new PsiFileBase(provider, fileType.getLanguage()) {
            @Override public FileType getFileType() { return provider.getFileType(); }
            @Override public String toString() { return "PDXtra file"; }
        };
    }

    @Override
    public PsiElement createElement(ASTNode node) {
        return node.getElementType() == SCALAR ? new PdxName(node) : new ASTWrapperPsiElement(node);
    }

    @Override
    public PsiParser createParser(Project project) {
        return (root, builder) -> {
            var file = builder.mark();
            new ScriptParser(builder, root.getLanguage() == PdxLanguage.INSTANCE).parse();
            file.done(root);
            return builder.getTreeBuilt();
        };
    }
}
