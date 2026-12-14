import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "audit_ui_localization", Path(__file__).with_name("audit-ui-localization.py"),
)
AUDIT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AUDIT)


class VisibleLiteralTests(unittest.TestCase):
    def test_reports_multiline_calls_on_the_line_where_the_call_starts(self):
        source = r'''
ui.heading(
    "Headline",
);
icons::button(
    ui,
    "icon",
    "Open \"quoted\"",
);
ui.label(&text(ctx, "catalog.key"));
ui.button("Continue");
ui.label("First line\
    second line");
'''
        self.assertEqual(AUDIT.source_literals(source), [
            (2, "Headline"),
            (5, r'Open \"quoted\"'),
            (11, "Continue"),
            (12, "First line\\\n    second line"),
        ])

    def test_icon_pattern_cannot_consume_the_following_statement(self):
        source = '''icons::button(ui, icon);
different(other, "Neither");
icons::button(ui, icon, "First"); ui.label("Second");
icons::button(ui, { touch(); icon }, "Uses block");
'''
        self.assertEqual(AUDIT.source_literals(source), [
            (3, "First"),
            (3, "Second"),
            (4, "Uses block"),
        ])
