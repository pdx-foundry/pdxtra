package pdxtra;

import com.intellij.lexer.Lexer;
import com.intellij.openapi.editor.colors.TextAttributesKey;
import com.intellij.openapi.fileTypes.SyntaxHighlighter;
import com.intellij.openapi.fileTypes.SyntaxHighlighterBase;
import com.intellij.openapi.fileTypes.SyntaxHighlighterFactory;
import com.intellij.openapi.project.Project;
import com.intellij.openapi.vfs.VirtualFile;
import com.intellij.psi.tree.IElementType;
import java.util.Map;

import static com.intellij.openapi.editor.DefaultLanguageHighlighterColors.*;

/** Lexical colors for every buffer, including files opened before project analysis. */
public final class PdxHighlighter extends SyntaxHighlighterBase {
    private static final Map<IElementType, TextAttributesKey> COLORS = Map.ofEntries(
        Map.entry(PdxLexer.COMMENT, LINE_COMMENT),
        Map.entry(PdxLexer.STRING, STRING),
        Map.entry(PdxLexer.NUMBER, NUMBER),
        Map.entry(PdxLexer.KEYWORD, KEYWORD),
        Map.entry(PdxLexer.VARIABLE, LOCAL_VARIABLE),
        Map.entry(PdxLexer.MATH_OPEN, BRACKETS), Map.entry(PdxLexer.MATH_CLOSE, BRACKETS),
        Map.entry(PdxLexer.MATH_BODY, CONSTANT),
        Map.entry(PdxLexer.OPEN, BRACES), Map.entry(PdxLexer.CLOSE, BRACES),
        Map.entry(PdxLexer.LP, PARENTHESES), Map.entry(PdxLexer.RP, PARENTHESES),
        Map.entry(PdxLexer.LB, BRACKETS), Map.entry(PdxLexer.RB, BRACKETS),
        Map.entry(PdxLexer.COMMA, COMMA),
        Map.entry(PdxLexer.SEMICOLON, SEMICOLON),
        Map.entry(PdxLexer.COLON, OPERATION_SIGN), Map.entry(PdxLexer.PIPE, OPERATION_SIGN),
        Map.entry(PdxLexer.QUESTION, OPERATION_SIGN), Map.entry(PdxLexer.BANG, OPERATION_SIGN),
        Map.entry(PdxLexer.EQ, OPERATION_SIGN), Map.entry(PdxLexer.COMPARE, OPERATION_SIGN),
        Map.entry(PdxLexer.LT, OPERATION_SIGN), Map.entry(PdxLexer.GT, OPERATION_SIGN)
    );

    @Override
    public Lexer getHighlightingLexer() {
        return new PdxLexer();
    }

    @Override
    public TextAttributesKey[] getTokenHighlights(IElementType token) {
        return pack(COLORS.get(token));
    }

    public static final class Factory extends SyntaxHighlighterFactory {
        @Override
        public SyntaxHighlighter getSyntaxHighlighter(Project project, VirtualFile file) {
            return new PdxHighlighter();
        }
    }
}
