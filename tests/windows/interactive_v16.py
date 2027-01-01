"""Regression coverage for the Windows editor and terminal protocols."""

import _winapi as win
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time

from classic_console import until
from conpty import Console, test_path, SYSTEM


HERE = Path(__file__).resolve().parent
ESC = b"\x1b"
START = ESC + b"[200~"
END = ESC + b"[201~"
ENABLE = ESC + b"[?2004h"
DISABLE = ESC + b"[?2004l"


def environment(root, flags):
    clean = {k: v for k, v in os.environ.items() if not k.upper().startswith("FSH_")}
    clean.pop("NO_COLOR", None)
    clean.update(HOME=str(root), USERPROFILE=str(root), INPUTRC=str(root / "inputrc"),
                 HISTFILE=str(root / "history"), PATH=test_path(Path(os.environ["SystemRoot"]) / "System32"),
                 PS1="v16> ", FSH_MODERN=flags, FSH_TERMINAL="vscode")
    return clean


def raw(console):
    return console.raw_output()


def prompt(c):
    c.expect(rb"v16>", plain=True)


def send(c, text):
    c.keys(text.encode("utf-8") + b"\r")


def line(c, text):
    c.expect(rb"(?:^|\r?\n)" + re.escape(text.encode()) + rb"\r?\n", plain=True)


def file_text(path, expected):
    until(lambda: path.is_file() and path.read_bytes().decode() == expected,
          f"{path.name} did not receive {expected!r}", timeout=5)


def defaults(exe, root):
    # Exercise a genuinely unset variable, distinct from an explicit empty list.
    env = environment(root, "")
    for k in ("FSH_MODERN", "FSH_TERMINAL", "WT_SESSION", "TERM_PROGRAM"):
        env.pop(k, None)
    (root / "history").write_text("echo history-default > accepted\n")
    (root / "package.json").write_text('{"scripts":{"build:fixture":"never execute"}}')
    with Console.open([exe], root, env, columns=120) as c:
        prompt(c)
        c.keys(b"echo hist")
        c.expect(b"ory-default", plain=True)
        assert not (root / "accepted").exists()
        c.keys(b"\x1b[C\r")
        file_text(root / "accepted", "history-default\n")
        prompt(c)
        send(c, "if true; then :; fi")
        prompt(c)
        assert ESC + b"[96m" in raw(c)
        c.keys(b"git ch\t")
        c.expect(b"cherry-pick", plain=True)
        c.keys(b"\x03")
        prompt(c)
        c.keys(b"npm run build:\t")
        c.expect(b"fixture", plain=True)
        c.keys(b"\x03")
        prompt(c)
        send(c, """show() { printf '[%s]\\n' "$@"; }; complete -W '"two words" other' show""")
        prompt(c)
        c.keys(b"show tw\t")
        c.expect(b"words", plain=True)
        send(c, "NEXT")
        c.expect(rb"\[two words\]\r?\n\[NEXT\]\r?\n", plain=True)
        prompt(c)
        assert not (root / ".fsh/completions-store").exists()
        assert not any(token in raw(c) for token in (ENABLE, b"]633;", b"]133;"))
        send(c, "exit 0")
        assert c.exit_code() == 0
    for overrides, marker in [
        (dict(WT_SESSION="test"), b"]133;"),
        (dict(TERM_PROGRAM="vscode", WT_SESSION="test"), b"]633;"),
        (dict(WT_SESSION="test", FSH_TERMINAL="none"), None),
        (dict(TERM_PROGRAM="vscode", FSH_MODERN="off"), None),
        (dict(TERM_PROGRAM="vscode", FSH_MODERN="menu"), None),
    ]:
        with Console.open([exe, "--norc"], root, dict(env, **overrides)) as c:
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0
            assert ENABLE not in raw(c)
            for token in (b"]633;", b"]133;"):
                assert (token in raw(c)) == (token == marker), (overrides, raw(c)[-500:])
    print("2.4 defaults, host detection and explicit overrides")


def semantics(exe, root):
    outputs = []
    for flags in ("", "all"):
        cwd = root / ("default" if not flags else "enhanced")
        cwd.mkdir()
        with Console.open([exe, "--norc"], cwd, environment(cwd, flags), columns=34) as c:
            prompt(c)
            # An unfinished word with command substitution is only previewed.
            c.keys(b'printf "%s" "$(touch side-effect)"')
            c.keys(b"\x03")
            prompt(c)
            assert not (cwd / "side-effect").exists()
            for command in [
                "show() { printf '<%s>\\n' \"$@\"; }; x='中 文'",
                "show \"$x\" 'é🙂' 'a;b' '' > args; false",
                "printf '%s\\n' \"$?\" > status; exit 7",
            ]:
                send(c, command)
                if "exit 7" not in command:
                    prompt(c)
            assert c.exit_code() == 7, c.transcript()
            outputs.append(((cwd / "args").read_bytes(), (cwd / "status").read_bytes()))
            if not flags:
                assert ENABLE not in raw(c) and b"]633;" not in raw(c)
            else:
                assert ESC + b"]633;C\x07" in raw(c)
                assert ESC + b"]633;D;7\x07" in raw(c)
    assert outputs == [(b"<\xe4\xb8\xad \xe6\x96\x87>\n<e\xcc\x81\xf0\x9f\x99\x82>\n<a;b>\n<>\n", b"1\n")] * 2
    print("empty and all command, argv and status parity")


def highlight(exe, root):
    for theme, key_color, invalid_color in (("light", 34, 31), ("dark", 96, 91), ("none", 0, 0),
                                             ("no-color-env", 0, 0)):
        env = environment(root, "highlight")
        env["FSH_THEME"] = theme
        if theme == "no-color-env":
            env["NO_COLOR"] = "1"
        with Console.open([exe, "--norc"], root, env) as c:
            prompt(c)
            send(c, "if true; then :; fi")
            prompt(c)
            c.keys(b"no-fsh-v16-command")
            if invalid_color:
                c.expect(re.escape(f"\x1b[{invalid_color}m".encode()))
                assert f"\x1b[{key_color}m".encode() in raw(c), raw(c)[-1000:]
            # Check unclosed quoting and an uncommitted substitution.
            c.keys(b' "$(touch highlight-side-effect')
            c.keys(b"\x03")
            prompt(c)
            assert not (root / "highlight-side-effect").exists()
            if not key_color:
                assert not re.search(rb"\x1b\[(?:31|34|91|96)m", raw(c)), raw(c)[-1000:]
            send(c, "exit 0")
            assert c.exit_code() == 0
    print("preview, light/dark, NO_COLOR and unclosed quoting without execution")


def multiline(exe, root):
    for flags in ("", "all"):
        cwd = root / (flags or "default")
        cwd.mkdir()
        multiline_session(exe, cwd, flags)


def multiline_session(exe, root, flags):
    env = environment(root, flags)
    env.update(TERM="xterm-256color", PS1=r"\[\e[32m\]P$?> \[\e[0m\]",
               PS2=r"\e[36mS$?> \e[0m", PROMPT_COMMAND="echo $? >> hooks")
    (root / "inputrc").write_text(
        '$if Bash\n$if mode=emacs\n$if term=xterm\n'
        '"\\C-x\\C-b": backward-char\n"\\C-xab": beginning-of-line\n'
        '$else\nset editing-mode invalid\n$endif\n$endif\n$endif\n')
    with Console.open([exe, "--norc"], root, env, columns=24, rows=20) as c:
        c.expect(rb"P0>", plain=True)
        send(c, "echo AZ\x18\x02B")
        line(c, "ABZ")
        send(c, "cho prefix\x18abe")
        line(c, "prefix")
        c.keys(b"echo cancel\x18\x1b")
        time.sleep(.12)
        send(c, "led")
        line(c, "cancelled")
        send(c, "false")
        c.expect(rb"P1>", plain=True)
        file_text(root / "hooks", "0\n0\n0\n0\n1\n")

        send(c, "cat > h <<END")
        c.expect(rb"S1>", plain=True)
        body = "abcdefghijklmnopqrstZ"
        c.keys(body.encode())
        c.expect(rb"Z", plain=True)
        c.resize(14, 20)
        time.sleep(.12)
        c.keys(b"\x02\x02\x06X\x1f")
        c.resize(32, 20)
        time.sleep(.12)
        c.keys(b"\x0c")
        c.expect(rb"S1>", plain=True)
        assert (root / "hooks").read_text().splitlines() == ["0", "0", "0", "0", "1"]
        c.keys(b"\r")
        c.expect(rb"S1>", plain=True)
        send(c, "END")
        file_text(root / "h", body + "\n")
        file_text(root / "hooks", "0\n0\n0\n0\n1\n0\n")

        # Recall an entire heredoc, then undo to a draft with a mid-line cursor.
        send(c, "echo A中Z\x02\x10\x1fB")
        line(c, "A中BZ")
        (root / "h").unlink()
        c.keys(b"\x10\x10\r")
        file_text(root / "h", body + "\n")
        send(c, "false")
        c.expect(rb"P1>", plain=True)
        send(c, 'printf "%s" "$?\\')
        c.expect(rb"S1>", plain=True)
        c.resize(17, 20)
        send(c, '续行" > status')
        file_text(root / "status", "1续行")
        assert b"unknown editing mode" not in raw(c)
    print("colored prompts, inputrc prefixes, Esc, heredoc, history undo and status passed")


def expansion(exe, root):
    env = environment(root, "paste")
    env.update(PS2="cont> ", HISTCONTROL="ignorespace")
    with Console.open([exe, "--norc"], root, env) as c:
        prompt(c)

        def check(cmd, expected):
            send(c, cmd)
            line(c, expected)
            prompt(c)

        literal = r'C:\项目!build\file'
        check(f'echo "{literal}" !! !$ !echo', literal + " !! !$ !echo")
        check("set -H; echo enabled", "enabled")
        check("echo source", "source")
        check("!!", "source")
        check("printf '%s\\n' '中文 words'", "中文 words")
        check("printf '<%s>\\n' !$", "<中文 words>")
        check("!echo", "source")
        check('echo "!!"', "echo source")
        check(r"echo '!!' \!echo", "!! !echo")
        send(c, "echo 'first")
        c.expect(rb"cont>", plain=True)
        send(c, "!!' > quoted")
        file_text(root / "quoted", "first\n!!\n")
        prompt(c)
        check(" history -s 'echo tail'; echo ready", "ready")
        send(c, 'echo "first')
        c.expect(rb"cont>", plain=True)
        send(c, '!$" > continued')
        file_text(root / "continued", "first\ntail\n")
        prompt(c)
        send(c, "echo bad > leaked; !missing")
        c.expect(rb"event not found", plain=True)
        prompt(c)
        check("echo status-$?", "status-1")
        assert not (root / "leaked").exists()

        check(" history -s 'echo guarded > marker'; echo ready", "ready")
        send(c, "!!:p")
        line(c, "echo guarded > marker")
        prompt(c)
        assert not (root / "marker").exists()
        check(" shopt -s histverify; echo verify", "verify")
        send(c, "!!")
        c.expect(rb"guarded > marker", plain=True)
        assert not (root / "marker").exists()
        send(c, "-edited")
        file_text(root / "marker-edited", "guarded\n")
        assert not (root / "marker").exists()
        prompt(c)
        check(" history -s 'echo cancelled > cancelled'; echo ready", "ready")
        send(c, "!!")
        c.expect(rb"cancelled > cancelled", plain=True)
        c.keys(b"\x03")
        prompt(c)
        check("echo alive", "alive")
        assert not (root / "cancelled").exists()
        send(c, 'read -r -p "raw> " value; echo "data=$value"')
        c.expect(rb"raw>", plain=True)
        send(c, "!! !$ !echo")
        line(c, "data=!! !$ !echo")
        prompt(c)
        check(" history -s 'echo pasted'; echo ready", "ready")
        c.keys(START + b"!! > first\r\necho '!!' > second" + END)
        c.expect(rb"second", plain=True)
        assert not (root / "first").exists()
        c.keys(b"\r")
        c.expect(rb"pasted > first", plain=True)
        assert not (root / "first").exists()
        c.keys(b"\r")
        file_text(root / "first", "pasted\n")
        file_text(root / "second", "!!\n")
        prompt(c)
        check("set +H; echo disabled", "disabled")
        check(f'echo "{literal}" !! !$ !echo', literal + " !! !$ !echo")
    with Console.open([exe, "--norc", "--nolineediting", "-H", "-O", "histverify"], root, env) as c:
        prompt(c)
        send(c, " history -s 'echo unsafe > cooked'; echo ready")
        line(c, "ready")
        prompt(c)
        for _ in range(2):
            send(c, "!!")
            line(c, "echo unsafe > cooked")
            prompt(c)
            assert not (root / "cooked").exists()
    print("history switches, quoting, failure, print-only, verification and multiline paste passed")


def history(exe, root):
    env = environment(root, "")
    env.update(HISTCONTROL="ignorespace", HISTSIZE="4", HISTFILESIZE="4")
    with Console.open([exe, "--norc"], root, env) as a, Console.open([exe, "--norc"], root, env) as b:
        prompt(a)
        prompt(b)

        def run(c, cmd):
            send(c, " " + cmd + "; echo SYNC")
            line(c, "SYNC")
            prompt(c)

        run(a, "history -s echo duplicate; history -a")
        run(b, "history -s echo duplicate; history -a; history -n; history -n")
        run(b, "history > seen")
        file_text(root / "seen", "    1  echo duplicate\n    2  echo duplicate\n")
        run(a, r"history -s $'echo old\necho 中文'; history -a; history -n")
        run(b, "history -n; history -s echo newer; history -a")
        run(a, "history -n; history -s echo newest; history -a")
        run(b, "history -n; history -n; history > merged")
        file_text(root / "merged", "    1  echo duplicate\n    2  echo old\necho 中文\n"
                  "    3  echo newer\n    4  echo newest\n")
        file_text(root / "history", "echo duplicate\necho old\\necho 中文\necho newer\necho newest\n")
        run(a, "history -c; history -r; history > reread")
        file_text(root / "reread", (root / "merged").read_bytes().decode())
        run(a, "HISTCONTROL=ignorespace:erasedups")
        run(b, "HISTCONTROL=ignorespace:erasedups; history -s echo newer; history -a")
        run(a, "history -n; history -n; history > moved")
        file_text(root / "moved", "    1  echo duplicate\n    2  echo old\necho 中文\n"
                  "    3  echo newest\n    4  echo newer\n")
        send(a, "\x12echo new\x12")
        line(a, "newest")
        prompt(a)
        for cancel in ("\x07", "\x1b"):
            a.keys("echo 草稿Z\x02\x12new".encode())
            a.expect(rb"reverse-i-search.*new", plain=True)
            a.keys(cancel.encode())
            prompt(a)
            send(a, "X")
            line(a, "草稿XZ")
            prompt(a)
        send(a, "history -s echo previous")
        prompt(a)
        send(a, "fc -s previous=replayed")
        line(a, "replayed")
        prompt(a)
    print("history merge, capped duplicates, multiline, reverse search, draft cursor and fc passed")


def words(exe, root):
    for flags in ("", "paste", "all"):
        cwd = root / ("default" if not flags else flags)
        cwd.mkdir()
        with Console.open([exe, "--norc"], cwd, environment(cwd, flags)) as c:
            prompt(c)

            def check(keys, result):
                send(c, "echo " + keys)
                line(c, result)
                prompt(c)

            # The second shell must not inherit the first shell's last kill.
            check("empty\x19", "empty")
            check("aa-bb\x1bbX\x1bfZ", "aa-XbbZ")
            check("中文 é🙂tail\x1bb\x1bbX\x1bfY", "中文 XéY🙂tail")
            # Adjacent forward kills append, backward kills prepend.
            check("left one two\x1bb\x1bb\x1bd\x1bdX\x19", "left Xone two")
            check("left red blue\x17\x17X\x19", "left Xred blue")
            # Rotate repeatedly, and undo the entire yank in one step.
            check("pick-\x19\x1by", "pick-one two")
            check("draft\x19\x1by\x1by\x1f", "draft")
            check("keep\x19!\x1by", "keepone two!")
            check("abCD\x02\x02\x0bX\x19", "abXCD")
            send(c, "discard\x15echo saved-\x19")
            line(c, "saved-discard")
            prompt(c)

            # A silent read cannot contribute a kill, even with -e requested.
            send(c, "read -es -p 'hidden> ' hidden; echo read-done")
            c.expect(rb"hidden>", plain=True)
            c.keys(b"private-marker\x17\r")
            line(c, "read-done")
            prompt(c)
            check("after-\x19", "after-discard")
            assert b"private-marker" not in raw(c)

            send(c, r'''bind '"\C-g": backward-word'; bind '"\M-z": kill-word' ''')
            prompt(c)
            check("rebound remove\x07\x1bzok", "rebound ok")
            send(c, r'''bind -r '\eb'; bind '"\C-o": yank'; bind '"\C-t": yank-pop' ''')
            prompt(c)
            check("plain\x1bbX", "plainX")
            check("rotate-\x0f\x14", "rotate-discard")
            # Cut a Unicode suffix including the closing quote, restore it,
            # undo once and restore again. Move across the family as one unit.
            value = "C:\\项目 A\\é🙂👨‍👩‍👧‍👦"
            c.keys(("printf '%s' '" + value + "'").encode())
            c.keys(b"\x02" * 4 + b"\x0b\x19\x1f\x19")
            c.resize(23, 25)
            c.keys(b"\x02\x02\x06\x06")
            c.resize(100, 25)
            send(c, " > word-unicode")
            file_text(cwd / "word-unicode", value)
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0
    print("word movement, session kill ring, yank-pop, undo, silent input and rebinding")


def paste_and_integration(exe, root):
    env = environment(root, "paste,integration")
    with Console.open([exe, "--norc"], root, env) as c:
        c.expect(re.escape(ENABLE))
        prompt(c)
        c.keys(START + "printf '%s' '中🙂' > first\r\nprintf '%s' '文\t字' > second\r\n".encode()
               + b"\x07" + END)
        c.expect(b"second", plain=True)
        assert not (root / "first").exists() and not (root / "second").exists()
        c.keys(b"\r")
        file_text(root / "first", "中🙂")
        file_text(root / "second", "文\t字")
        prompt(c)
        c.keys(START + b"touch cancelled\r\n\x03" + END)
        send(c, "touch after-cancel")
        until((root / "after-cancel").exists, "editor did not recover from cancelled paste")
        assert not (root / "cancelled").exists()
        prompt(c)
        # Send the opener in two chunks, including a delay across bare Escape.
        c.keys(ESC)
        time.sleep(.08)
        c.keys(b"[200~touch delayed\r\n" + END)
        c.expect(b"touch delayed", plain=True)
        assert not (root / "delayed").exists()
        c.keys(b"\r")
        until((root / "delayed").exists, "split paste was not committed")
        prompt(c)
        c.keys(b"echo ABC\x1b[DZ > /dev/null\x03")
        prompt(c)
        send(c, "touch cooked-ready; read -r value; printf '%s' \"$value\" > cooked-in")
        until((root / "cooked-ready").exists, "read did not begin")
        assert raw(c).rfind(DISABLE) > raw(c).rfind(ENABLE), raw(c)[-200:]
        send(c, "foreground input")
        file_text(root / "cooked-in", "foreground input")
        prompt(c)
        send(c, "exit 4")
        assert c.exit_code() == 4
        assert ESC + b"]633;D;4\x07" in raw(c)
    env["FSH_TERMINAL"] = "windows-terminal"
    with Console.open([exe, "--norc"], root, env) as c:
        c.expect(rb"\x1b\]9;9;[^\x07]+\x07")
        prompt(c)
        send(c, "exit 3")
        assert c.exit_code() == 3
        assert ESC + b"]133;C\x07" in raw(c) and ESC + b"]133;D;3\x07" in raw(c)
    env["FSH_TERMINAL"] = "none"
    with Console.open([exe, "--norc"], root, env) as c:
        prompt(c)
        send(c, "exit")
        assert c.exit_code() == 0
        assert ENABLE not in raw(c) and b"]633;" not in raw(c) and b"]133;" not in raw(c)
    print("bracketed paste, cancellation, foreground handoff and both OSC profiles")


def suggestion_cursor(exe, root, host=SYSTEM):
    for mode in ("default", "all", "suggest"):
        (root / "history").write_text("whoami\n")
        env = environment(root, mode)
        if mode == "default":
            env.pop("FSH_MODERN")
        with Console.open([exe, "--norc"], root, env, columns=80, host=host) as c:
            prompt(c)
            start = len(raw(c))
            c.keys(b"who")
            c.expect(b"ami", plain=True)
            # Include asynchronous highlight updates and consecutive deletes.
            for _ in range(8):
                for key in (b"\x7f", b"\x7f", b"h", b"o"):
                    c.keys(key)
                    time.sleep(.025)
            c.keys(b"\x7f\x7fho" * 8)
            c.keys(b"\x1b[D")
            time.sleep(.1)
            frames = raw(c)[start:]
            # ConPTY may end a frame by showing the cursor, or leave it
            # visible until the next frame hides it. Neither transition
            # should occur at the suggestion's end before repositioning.
            bad = re.search(rb"ami(?:\x1b\[[0-9;]*[Km])*\x1b\[\?25[hl]", frames)
            assert not bad, (mode, frames[max(0, bad.start()-50):bad.end()+50])
            # Insert at wh|o and check the actual command, without accepting ami.
            c.keys(b"X\x01echo \r")
            line(c, "whXo")
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0
    print("history cursor during repeated Backspace and Left")


def suggestions(exe, root):
    env = environment(root, "suggest")
    env.update(FSH_THEME="none", HISTIGNORE="*private-suggestion*")
    (root / "history").write_text(
        "printf '%s' '中文é🙂' > accepted\n"
        "printf 'private-suggestion' > private-suggestion\n",
        encoding="utf-8",
    )
    with Console.open([exe, "--norc"], root, env, columns=22) as c:
        prompt(c)
        c.keys("printf '%s' '中".encode())
        c.expect("文".encode(), plain=True)
        assert not (root / "accepted").exists()
        c.resize(29, 25)
        c.keys(b"\x1b[C\r")
        file_text(root / "accepted", "中文é🙂")
        prompt(c)
        c.keys(b"printf 'priv")
        c.keys(b"\x03")
        prompt(c)
        assert b"private-suggestion" not in raw(c)
        send(c, "exit 0")
        assert c.exit_code() == 0
    print("filtered Unicode history suggestions across wrap and resize")


def menu(exe, root):
    env = environment(root, "menu")
    with Console.open([exe, "--norc"], root, env) as c:
        prompt(c)
        send(c, r"""show() { printf '<%s>' "$@" > choice; }; complete -W 'aa ab ac ad ae af ag ah' show""")
        prompt(c)
        c.keys(b"show a\t")
        c.expect(rb"1-5 / 8", plain=True)
        c.keys(b"\x1b[6~")
        c.expect(rb"6-8 / 8", plain=True)
        c.keys(b"\x1b[B\r")
        assert not (root / "choice").exists()
        c.keys(b"\r")
        file_text(root / "choice", "<ag>")
        prompt(c)

        c.keys(b"show a\t")
        c.expect(rb"1-5 / 8", plain=True)
        c.keys(ESC)
        c.keys(b"x\r")
        file_text(root / "choice", "<ax>")
        prompt(c)

        c.keys(b"echp\t")
        c.expect(rb"\? echo", plain=True)
        assert not (root / "corrected").exists()
        c.keys(b"\r")
        send(c, "ok > corrected")
        file_text(root / "corrected", "ok\n")
        prompt(c)

        # The worker can't return until after all three Tabs have arrived.
        send(c, r"""_delayed() { touch pending; until test -f go; do sleep .02; done; COMPREPLY=(aa ab ac ad); }; complete -F _delayed show""")
        prompt(c)
        c.keys(b"show a\t\t\t")
        until((root / "pending").exists, "completion did not start")
        (root / "go").touch()
        c.expect(b"> ac", plain=True)
        c.keys(b"\x1b[Z")
        c.expect(b"> ab", plain=True)
        c.keys(b"\x03")
        prompt(c)

        send(c, r"""_slow() { touch started; until test -f release; do sleep .05; done; COMPREPLY=(outdated); }; complete -F _slow show""")
        prompt(c)
        c.keys(b"show out\t")
        until((root / "started").exists, "completion did not start")
        # Enter before the slow callback returns must not run "show out".
        c.keys(b"\r")
        time.sleep(.08)
        assert (root / "choice").read_text() == "<ax>"
        c.keys(b"come\r")
        file_text(root / "choice", "<outcome>")
        prompt(c)
        (root / "release").touch()
        send(c, "show current")
        file_text(root / "choice", "<current>")
        assert b"show outdated" not in raw(c)
        prompt(c)
        send(c, "exit")
        assert c.exit_code() == 0
    print("programmable menu, paging, Esc, confirmed typo and stale completion")


def git_status(exe, root):
    git = shutil.which("git.exe")
    if git is None:
        raise AssertionError("git.exe required by Windows CI")
    env = environment(root, "git")
    (root / "repo").mkdir()
    repo = root / "repo"
    for arguments in [["init", "-b", "verify-branch"], ["-c", "user.name=fixture", "-c",
                      "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "fixture"]]:
        subprocess.run([git, *arguments], cwd=repo, check=True, capture_output=True)
    (repo / "untracked").touch()
    env["PATH"] = str(Path(git).parent) + os.pathsep + env["PATH"]
    with Console.open([exe, "--norc"], repo, env) as c:
        prompt(c)
        c.expect(rb"\[verify-branch\*\]", plain=True)
        send(c, "git checkout --detach HEAD")
        prompt(c)
        c.expect(rb"\[[0-9a-f]{8}\*\]", plain=True)
        send(c, "exit")
        assert c.exit_code() == 0

    fixture = root / "fixture"
    fixture.mkdir()
    subprocess.run(["rustc", str(HERE / "git_v16.rs"), "-o", str(fixture / "git.exe")],
                   check=True, cwd=root)
    env["PATH"] = str(fixture) + os.pathsep + environment(root, "git")["PATH"]
    for name in ("old", "new", "timeout", "large"):
        (root / name).mkdir()
    with Console.open([exe, "--norc"], root / "old", env) as c:
        prompt(c)
        until((root / "old" / "query-started").exists, "old Git query did not start")
        send(c, "cd ../new")
        c.expect(rb"\[current-fixture\]", plain=True)
        assert b"obsolete-fixture" not in raw(c)
        send(c, "cd ../large")
        c.expect(rb"\[large-fixture\*\]", plain=True)
        send(c, "cd ../timeout")
        prompt(c)
        pidfile = root / "timeout" / "query-pid"
        until(lambda: pidfile.exists() and pidfile.stat().st_size != 0, "timed Git query did not start")
        try:
            handle = win.OpenProcess(0x100000, False, int(pidfile.read_text()))
        except OSError as e:
            if e.winerror != 87:  # already reaped
                raise
        else:
            try:
                send(c, "touch responsive")
                until((root / "timeout" / "responsive").exists, "Git delayed the editor")
                assert win.WaitForSingleObject(handle, 3000) == win.WAIT_OBJECT_0
            finally:
                win.CloseHandle(handle)
        assert b"too-late" not in raw(c)
        send(c, "exit 0")
        assert c.exit_code() == 0
    # Close the shell immediately after its first child starts. Assert before
    # Console.open releases its own job, so the fixture cannot mask a leak.
    pidfile.unlink(missing_ok=True)
    with Console.open([exe, "--norc"], root / "timeout", env) as c:
        prompt(c)
        until(lambda: pidfile.exists() and pidfile.stat().st_size != 0, "exit query did not start")
        handle = win.OpenProcess(0x100000, False, int(pidfile.read_text()))
        try:
            send(c, "exit 0")
            assert c.exit_code() == 0
            assert win.WaitForSingleObject(handle, 1000) == win.WAIT_OBJECT_0, "Git survived shell exit"
        finally:
            win.CloseHandle(handle)
    print("Git real repository, detached HEAD, limits, cwd rollover and timeout")


def notifications(exe, root):
    env = environment(root, "menu")
    with Console.open([exe, "--norc"], root, env) as c:
        prompt(c)

        def launch(code):
            send(c, f"{{ until test -f go{code}; do sleep .02; done; exit {code}; }} & p=$!")
            prompt(c)

        def release(code):
            (root / f"go{code}").touch()
            c.expect(fr"\[\d+\] +Exit {code} ".encode(), plain=True)

        send(c, "set -mb; echo history-needle")
        line(c, "history-needle")
        prompt(c)
        launch(31)
        c.keys("echo 中文éZ".encode() + b"\x02")
        c.expect("中文".encode(), plain=True)
        release(31)
        c.keys(b"X\r")
        line(c, "中文éXZ")
        prompt(c)
        send(c, 'jobs -n; wait -np got "$p"; echo "saved=$?:$((got==p))"; wait -np got; echo "again=$?:$got"')
        line(c, "saved=31:1")
        line(c, "again=127:")
        prompt(c)
        launch(32)
        c.keys(b"\x12needle")
        c.expect(rb"reverse-i-search.*needle", plain=True)
        release(32)
        c.expect(rb"reverse-i-search", plain=True)
        c.keys(b"\r")
        line(c, "history-needle")
        prompt(c)
        send(c, "complete -W 'aa ab ac ad ae af ag ah' echo")
        prompt(c)
        launch(33)
        c.keys(b"echo a\t")
        c.expect(rb"1-5 / 8", plain=True)
        release(33)
        c.expect(rb"1-5 / 8", plain=True)
        c.keys(b"\x1b[B\r\r")
        line(c, "ab")
        prompt(c)
        send(c, "set +b; wait")
        prompt(c)
        launch(34)
        c.keys(b"echo half")
        (root / "go34").touch()
        time.sleep(.25)
        assert "Exit 34 " not in c.transcript()
        send(c, "-line")
        line(c, "half-line")
        c.expect(rb"\[\d+\] +Exit 34 ", plain=True)
        prompt(c)
        send(c, 'wait "$p"; echo rc=$?')
        line(c, "rc=34")
        prompt(c)
        # A native writer bypasses Output::route. Check the submitted buffer
        # independently of the terminal's placement of the native text.
        (root / "writer.py").write_text(
            "from pathlib import Path\nimport time\n"
            "while not Path('native-go').exists(): time.sleep(.02)\n"
            "print('DIRECT-NATIVE', flush=True)\nraise SystemExit(35)\n", encoding="utf-8")
        send(c, "set -b; " + shlex.quote(Path(sys.executable).as_posix()) + " writer.py & p=$!")
        prompt(c)
        c.keys(b"echo direct-Z\x02")
        c.expect(rb"direct-Z", plain=True)
        (root / "native-go").touch()
        c.expect(rb"DIRECT-NATIVE", plain=True)
        c.expect(rb"\[\d+\] +Exit 35 ", plain=True)
        send(c, "X")
        line(c, "direct-XZ")
        prompt(c)
        send(c, "exit 0")
        assert c.exit_code() == 0
        for code in range(31, 36):
            assert len(re.findall(fr"\[\d+\] +Exit {code} ", c.transcript())) == 1
    print("immediate and deferred notifications, saved status, Unicode, search and menu")


def output(exe, root):
    env = environment(root, "async-output")
    with Console.open([exe, "--norc"], root, env, columns=29) as c:
        prompt(c)
        send(c, r"""{ until test -f go; do sleep .05; done; for i in 1 2 3 4; do printf '后台-%s-中\n' "$i"; done; printf 'partial'; until test -f tail; do sleep .05; done; printf '%s\n' '-end'; } &""")
        prompt(c)
        c.keys("printf '%s' '中é🙂Z' > edited".encode())
        c.keys(b"\x01" + b"\x1b[C" * len("printf '%s' '"))
        (root / "go").touch()
        # When replacing an already drawn prompt row ConPTY can emit a
        # carriage return without a line feed before the first output row.
        for row in ("后台-1-中", "后台-4-中"):
            c.expect(rb"(?:^|[\r\n])" + re.escape(row.encode()) + rb"\r?\n", plain=True)
        c.expect(rb"partial", plain=True)
        (root / "tail").touch()
        c.expect(rb"-end", plain=True)
        c.resize(22, 25)
        c.keys(b"Q\r")
        file_text(root / "edited", "Q中é🙂Z")
        prompt(c)
        send(c, "wait; exit 0")
        assert c.exit_code() == 0
    print("background shell output preserves multiline Unicode input and cursor through resize")


def main():
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    tests = {test.__name__: test for test in (defaults, semantics, words, history, expansion, multiline, highlight, paste_and_integration, suggestion_cursor, suggestions, menu, git_status, notifications, output)}
    for name in sys.argv[2:] or tests.keys():
        with tempfile.TemporaryDirectory(prefix=f"fsh-v16-{name}-") as path:
            tests[name](exe, Path(path))


if __name__ == "__main__":
    main()
