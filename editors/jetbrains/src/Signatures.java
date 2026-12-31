package pdxtra;

import com.intellij.lang.PsiBuilder;
import com.intellij.psi.tree.IElementType;
import static pdxtra.PdxLexer.*;
import static pdxtra.PdxParser.*;

/** Context-sensitive part of the augmented grammar inside scripted declarations. */
final class Signatures {
    private final PsiBuilder b;
    private final ScriptParser script;

    Signatures(PsiBuilder builder, ScriptParser script) {
        b = builder;
        this.script = script;
    }

    static boolean isName(String text) {
        return !text.isEmpty() && text.codePoints().allMatch(c -> c == '_' || Character.isLetterOrDigit(c));
    }

    boolean startsFunction() {
        if (b.getTokenType() != KEYWORD) return false;
        return "scripted_trigger".equals(b.getTokenText()) || "scripted_effect".equals(b.getTokenText());
    }

    boolean parse() {
        b.advanceLexer();
        if (!name()) return false;
        if (b.getTokenType() == LT && !scopes(SCOPE_LIST)) return false;
        if (b.getTokenType() != LP) return false;

        // In "scripted_trigger check() = yes" the second word is an ordinary key.
        int width = script.wordWidth(0);
        if (OPERATORS.contains(b.rawLookup(script.skipTrivia(width)))) {
            for (int i = 0; i < width; i++) {
                if (b.rawLookup(i) == RP) return false;
            }
        }

        boolean closed = parameters();
        return !closed || !OPERATORS.contains(b.getTokenType());
    }

    private boolean name() {
        if (!WORD_PARTS.contains(b.getTokenType()) || !isName(b.getTokenText())) return false;
        b.advanceLexer();
        return true;
    }

    private boolean take(IElementType token) {
        if (b.getTokenType() != token) return false;
        b.advanceLexer();
        return true;
    }

    private boolean scopes(IElementType kind) {
        var list = b.mark();
        b.advanceLexer();
        boolean first = true;
        do {
            var slot = b.mark();
            if (b.lookAhead(1) == COLON && name()) {
                b.advanceLexer();
            } else if (!first) {
                slot.drop();
                list.done(kind);
                return false;
            }

            var union = b.mark();
            boolean valid = name();
            while (valid && take(PIPE)) valid = name();
            if (valid) union.done(SCOPE_UNION);
            else union.drop();
            slot.done(SCOPE_SLOT);
            if (!valid) {
                list.done(kind);
                return false;
            }
            first = false;
        } while (take(COMMA));
        boolean closed = take(GT);
        list.done(kind);
        return closed;
    }

    private boolean parameters() {
        var list = b.mark();
        b.advanceLexer();
        PsiBuilder.Marker possibleSibling = null;
        while (!b.eof() && b.getTokenType() != RP) {
            if (possibleSibling == null && startsNewItem()) possibleSibling = b.mark();
            var param = b.mark();
            if (!name()) {
                param.drop();
                break;
            }
            take(QUESTION);
            if (take(COLON)) {
                var type = b.mark();
                if (!name()) {
                    type.drop();
                    param.done(PARAMETER);
                    break;
                }
                if (b.getTokenType() == LT) scopes(TYPE_ARGUMENTS);
                type.done(TYPE);
            }
            if (take(EQ)) defaultValue();
            param.done(PARAMETER);
            if (!take(COMMA)) break;
        }

        boolean closed = take(RP);
        if (possibleSibling != null) {
            if (closed) possibleSibling.drop();
            else possibleSibling.rollbackTo();
        }
        list.done(PARAMETERS);
        return closed;
    }

    private boolean startsNewItem() {
        int previous = -1;
        while (TRIVIA.contains(b.rawLookup(previous))) previous--;
        var text = b.getOriginalText();
        int end = b.getCurrentOffset();
        for (int i = b.rawTokenTypeStart(previous + 1); i < end; i++) {
            if (text.charAt(i) != '\n') continue;
            if (startsFunction()) return true;
            int width = script.wordWidth(0);
            if (width == 0) return false;
            int after = script.skipTrivia(width);
            if (OPERATORS.contains(b.rawLookup(after))) return true;
            return b.rawLookup(width - 1) == COLON && b.rawLookup(script.skipTrivia(after + 1)) == EQ;
        }
        return false;
    }

    private void defaultValue() {
        var token = b.getTokenType();
        if (token == OPEN) {
            script.blockDefault();
        } else if (token == MATH_OPEN) {
            script.math();
        } else if (token == STRING) {
            script.scalar(1);
        } else {
            int width = 0;
            while (WORD_PARTS.contains(b.rawLookup(width)) && b.rawLookup(width) != COMMA && b.rawLookup(width) != RP) {
                width++;
            }
            if (width > 0) script.scalar(width);
        }
    }
}
