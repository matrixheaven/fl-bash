"""Build the auditable option index from shipped completion declarations and probes."""
import csv
import json
from pathlib import Path
from applets26 import ROOT
from option_effects import cases, SNAPSHOT, DIFF

# Options missing from, or more specific than, completion declarations.
additional = {
    "gzip": "--rsyncable --synchronous --silent --to-stdout --uncompress",
    "gunzip": "--rsyncable --synchronous --silent --to-stdout --uncompress",
    "stat": "%x %X %y %Y %w %W %U %G %u %g %i %h %n %F %s %a %%",
    "cygpath": "-l", "unixpath": "-l", "winpath": "-l", "timeout": "--foreground", "tee": "-i",
    "cp": "--reflink=always --reflink=auto --reflink=never",
    "jq": "--stream include import module",
    "dos2unix": "-n", "unix2dos": "-n", "du": "--time", "ls": "-i --color=always",
}
# Evidence only covers the named combinations, never an entire command family.
groups = [
    ("awk gawk","--posix --traditional","recognized","awk.rs","仅解析模式名称，未实施完整方言切换"),
    ("gzip gunzip","--synchronous","partial","compression","同步写仅文件输出"),
    ("gzip","--rsyncable","partial","compression","按内容刷新，分块边界与 GNU 可能不同"),
    ("gunzip","--rsyncable","recognized","compression","解压阶段不改变分块"),
    ("gzip gunzip","-c -t -k -d -N -n -q -v -l -S -f -r -1 -9 -V --suffix","partial","compression","多成员汇总全部数据，详细格式与 GNU 有差异"),
    ("gzip gunzip","-k","partial","A080 A107","仅适用文件输出"),
    ("awk gawk","--csv","partial","A001 A024 scripts","FS、RS 不参与 CSV 分隔"),
    ("sed","--sandbox","partial","A092 B050 scripts","限制脚本 e/r/w 和变体，不隔离命令行文件"),
    ("sed","-u --unbuffered","partial","scripts","末行地址仍需预读"),
    ("cp","--reflink=never --reflink=auto -i","partial","A088 C012 metadata","手动复制或普通复制"),
    ("cp","--reflink=always","unsupported","metadata","使用支持克隆的文件系统和外部 cp"),
    ("stat","%y %U %G %i %h","partial","A057 A084 metadata","Windows 账户按 SID 查询，链接 ID 取自系统"),
    ("stat","%u %g","unsupported","metadata","Windows 无 POSIX 数字 ID，使用 %U 和 %G"),
    ("install","-D -d","partial","A030 metadata","多源要求已有目标目录"),
    ("install","-m --mode","unsupported","A085 metadata","Windows 使用目标 DACL"),
    ("touch","-r -d","partial","A062 A100 metadata","按文件系统精度回读"),
    ("find","-execdir -print0 -delete","partial","A089 arguments","在隔离目录核对批量参数及目标路径"),
    ("xargs","-P -0 -r -n","partial","A103 arguments","按批调度，最多 256 个并发工作线程"),
    ("grep egrep fgrep","-r -C -z -m -I -a","partial","scripts","按对应 grep 方言核对"),
    ("jq","--stream include import module","unsupported","filters","使用外部 jq 并取消 FLASH_SH_JQ=builtin"),
    ("jq","-e --argjson -c -r","partial","filters","另见 jq 扩展差分"),
    ("cygpath unixpath winpath","-l","recognized","help","兼容拼写"),
    ("timeout","--foreground","recognized","help","S151 终端控制"),
    ("tee","-i","recognized","help","S146 中断处理"),
    ("ls","-i --color=always","unsupported","A034 A086","S148"),
    ("du","--time","unsupported","A095","S148"),
    ("dos2unix unix2dos","-n","unsupported","A014 A066","S149，当前用 --stdout 重定向到新文件"),
]
states = {"full","partial","recognized","unsupported","unverified"}

def coverage(key, fields):
    status = "partial"
    if fields == "match":
        gap = "本例与参照一致，未覆盖全部组合"
    elif fields == "host":
        gap = "本机断言，未对照外部实现"
    else:
        gap = "参照差异 " + fields
    name, flag = key.split()
    if key == "tee --ignore-interrupts":
        status, gap = "recognized", "仅识别，未改变中断处理"
    elif key == "ls --color":
        status, gap = "unsupported", "裸选项拒绝，auto 和 never 不着色"
    elif key == "cp --reflink":
        status, gap = "unsupported", "裸选项要求克隆，可用 --reflink=auto"
    elif name == "mkdir" and flag in ("-m","--mode"):
        status, gap = "recognized", "创建目录，Windows 不设置 Unix 模式"
    elif name == "ln" and flag in ("--relative","-r","-s","--symbolic"):
        gap = "本机实测 WinError 1314，未验证有权限时的目标"
    elif (name == "egrep" and flag in ("-F","--fixed-strings","-G","-P") or
          name == "fgrep" and flag in ("-E","--extended-regexp","-G","-P")):
        status, gap = "unsupported", "与别名默认匹配器冲突，改用 grep"
    elif name in ("egrep","fgrep") and fields == "stderr":
        gap = "外部包装器有额外警告"
    elif name == "wc" and flag in ("-w","--words"):
        gap = "C 区域下中文词数与参照不同"
    elif name == "cp" and fields == "files":
        gap = "普通复制的修改时间与参照不同"
    elif name == "gzip" and fields == "stdout" and flag != "--version":
        gap = "解压内容一致，压缩长度有差异"
    elif key == "tee -p":
        gap = "仅验证文件与标准输出，断管另测"
    elif name == "uname":
        gap = "Windows 平台字段由内置映射提供，未对照 MSYS"
    return status, "effect:"+key, gap


def generate(dest):
    probes=cases()
    diff=json.loads(DIFF.read_text("utf8"))
    assert probes.keys()==diff.keys()==json.loads(SNAPSHOT.read_text("utf8")).keys()
    used=set()
    refs=json.loads((ROOT/"docs/compat/applet-v2.6-refs.json").read_text("utf8"))
    manual=(ROOT/"src/applets/help.txt").read_text("utf8").strip().split("\n\n")
    rules=json.loads((ROOT/"completions/applets.json").read_text("utf8"))
    defaults={name:entry.splitlines()[1] for entry in manual for name in entry.split()[0].split(",")}
    rows=[]
    for rule in rules:
        family=[rule["command"],*rule.get("aliases",[])]
        for name in family:
            ref=refs["tools"][name]
            options={v if isinstance(v,str) else v["name"]:{} if isinstance(v,str) else v
                     for v in rule["options"]}
            for key in additional.get(name,"").split():
                options.setdefault(key,{})
            for flag,v in options.items():
                status,evidence,gap="unverified","","待单独核对行为"
                for names,flags,level,ids,note in groups:
                    if name in names.split() and flag in flags.split():
                        status,evidence,gap=level,ids,note
                if flag in ("--help","-h") and not (flag=="-h" and name in ("du","ls","sort","grep","egrep","fgrep","touch","nl","od")):
                    status,evidence,gap="partial","help.rs","仅单独使用时显示帮助"
                key = name+" "+flag
                if key in probes:
                    assert status == "unverified", key
                    used.add(key)
                    status,evidence,gap=coverage(key,diff[key])
                assert status in states
                assert status!="full" or all(token in evidence for token in ("positive:","negative:","effect:"))
                limits=["/".join(group) for group in rule.get("exclusive",[]) if flag in group]
                if v.get("attached"):
                    limits.append("attached")
                kind="|".join(v.get("values",[])) or v.get("takes","flag")
                if flag in ("-n",) and name in ("unix2dos","dos2unix"):
                    kind="input output"
                if flag.startswith("%"):
                    kind="format"
                rows.append([name,rule["command"],flag,kind," ".join(limits),status,"Windows",
                             ref.get("version","missing"),defaults[name],evidence,gap,
                             "external "+("cygpath" if name in ("unixpath","winpath") else name)])
    assert used==probes.keys()
    assert len({r[0] for r in rows})==71
    with dest.open("w",encoding="utf8",newline="") as f:
        w=csv.writer(f,lineterminator="\n")
        w.writerow("entry primary spelling argument constraints status platform reference default evidence gap alternative".split())
        w.writerows(sorted(rows))

if __name__=="__main__":
    generate(ROOT/"docs/compat/applet-v2.6-options.csv")
