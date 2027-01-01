// NSIS extracts the payload into its private temporary directory.
// Only files listed by this installer and unchanged since installation are owned.
using System;
using System.IO;
using System.Linq;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using Microsoft.Win32;

class Install {
    const string State = ".fsh-install";
#if SANDBOX
    const string Apps = @"Software\fsh-test-APPID\Apps";
    const string Env = @"Software\fsh-test-APPID\Environment";
#else
    const string Apps = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\fsh";
    const string Env = "Environment";
#endif
    static readonly StringComparer Eq = StringComparer.OrdinalIgnoreCase;
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateHardLink(string link, string file, IntPtr reserved);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, string l, uint flags, uint ms, out IntPtr result);
    static string Hash(string file) {
        using (var stream = File.OpenRead(file))
        using (var sha = SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(stream));
    }
    static void CheckDirectory(string dir) {
        if (Directory.Exists(dir) && (File.GetAttributes(dir) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("Linked directory: " + dir);
    }
    static bool Same(string a, string b) {
        return Eq.Equals(a.Trim().Trim('"').TrimEnd('\\'), b.TrimEnd('\\'));
    }
    static int Main(string[] args) {
        try {
            using (var mutex = new System.Threading.Mutex(false, @"Local\fsh.setup")) {
                if (!mutex.WaitOne(0)) throw new IOException("Another setup is running.");
                try { Run(args); } finally { mutex.ReleaseMutex(); }
            }
            return 0;
        } catch (Exception e) { Console.WriteLine(e.Message); return 1; }
    }
    static void Run(string[] args) {
        bool remove = args[0] == "remove";
        string root = Path.GetFullPath(args[1]).TrimEnd('\\');
        if (root.Length <= 3 || root.Contains(";")) throw new IOException("Invalid directory");
        string bin = Path.Combine(root, "bin"), state = Path.Combine(root, State);
        string source = AppDomain.CurrentDomain.BaseDirectory;
        string[] known = File.ReadAllLines(Path.Combine(source, "tools.txt"));
        string[] selected = remove ? new string[0] : args[2].Split(new[]{','}, StringSplitOptions.RemoveEmptyEntries);
        if (selected.Except(known).Any() || selected.Distinct().Count() != selected.Length) throw new IOException("Unknown command");
        string[] core = { "fsh.exe", "uninstall.exe", "LICENSE", "NOTICE", "THIRD_PARTY_LICENSE_TEXTS.txt" };
        string image = @"bin\fsh-tools.exe";
        var allowed = new HashSet<string>(core.Concat(known.Select(n => @"bin\" + n + ".exe")));
        allowed.Add(image);
        var old = new Dictionary<string,string>();
        CheckDirectory(root);
        CheckDirectory(bin);
        bool managed = File.Exists(state);
        if (remove && !managed) throw new IOException("Missing " + state);
        string flags = "";
        if (managed) {
            var lines = File.ReadAllLines(state);
            if (lines.Length == 0 || !lines[0].StartsWith("fsh1 ")) throw new IOException("Invalid " + state);
            flags = lines[0];
            foreach (var line in lines.Skip(1)) {
                var fields = line.Split('|');
                if (fields.Length != 2 || !allowed.Contains(fields[0])) throw new IOException("Invalid " + state);
                old.Add(fields[0], fields[1]);
            }
        }
        bool portable = remove ? flags.Contains("portable") : args[3] == "portable";
        if (managed && portable != flags.Contains("portable")) throw new IOException("Installation mode mismatch");
        string location = (string)Registry.GetValue(@"HKEY_CURRENT_USER\" + Apps, "InstallLocation", null);
        if (!portable && location != null && !Same(location, root))
            throw new IOException("Uninstall the previous copy first: " + location);
        var next = new List<string>();
        if (!remove) {
            next.AddRange(core);
            if (selected.Length > 0) next.Add(image);
            next.AddRange(selected.Select(n => @"bin\" + n + ".exe"));
        }
        var owned = new List<string>();
        foreach (string name in old.Keys.Union(next)) {
            string file = Path.Combine(root, name);
            if (!File.Exists(file)) continue;
            if (old.ContainsKey(name) && old[name] == Hash(file)) owned.Add(name);
            else if (!remove) throw new IOException("Existing or changed file: " + file);
        }
        if (managed) owned.Add(State);
        bool createdRoot = !Directory.Exists(root) || flags.Contains(" +createdRoot");
        bool createdBin = !Directory.Exists(bin) || flags.Contains(" +createdBin");
        Directory.CreateDirectory(root);
        string stage = Path.Combine(root, ".stage-" + Guid.NewGuid().ToString("N"));
        string backup = Path.Combine(stage,"old");
        Directory.CreateDirectory(Path.Combine(backup,"bin"));
        Directory.CreateDirectory(Path.Combine(stage,"bin"));
        var moved = new List<string>();
        var added = new List<string>();
        bool success = false;
        try {
            if (!remove) {
                foreach (string name in core) File.Copy(Path.Combine(source,name), Path.Combine(stage,name));
                if (selected.Length > 0) {
                    string payload = Path.Combine(stage,image);
                    File.Copy(Path.Combine(source,"fsh-tools.exe"), payload);
                    foreach (string name in selected)
                        if (!CreateHardLink(Path.Combine(stage,"bin",name+".exe"),payload,IntPtr.Zero))
                            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
                    Directory.CreateDirectory(bin);
                }
            }
            using (var env = portable ? null : Registry.CurrentUser.CreateSubKey(Env)) {
                string original = portable ? null : (string)env.GetValue("Path", null, RegistryValueOptions.DoNotExpandEnvironmentNames);
                var kind = original == null ? RegistryValueKind.ExpandString : env.GetValueKind("Path");
                var paths = original == null || original == "" ? new List<string>() : original.Split(';').ToList();
                string header = portable ? "fsh1 portable" : "fsh1 ";
                if (!portable && (original == null || flags.Contains(" +missingPath"))) header += " +missingPath";
                if (createdRoot) header += " +createdRoot";
                if (createdBin && selected.Length > 0) header += " +createdBin";
                if (!portable) foreach (string dir in new[]{root,bin}) {
                    string tag = dir == root ? " +root" : " +bin";
                    bool own = flags.Contains(tag);
                    if (remove || (dir == bin && selected.Length == 0)) {
                        if (own) {
                            int i = paths.FindLastIndex(p => Same(p,dir));
                            if (i >= 0) paths.RemoveAt(i);
                        }
                    } else {
                        if (!paths.Any(p => Same(p,dir))) { paths.Add(dir); own = true; }
                        if (own) header += tag;
                    }
                }
                if (!remove) {
                    File.WriteAllLines(Path.Combine(stage, State), new[]{header}.Concat(next.Select(n => n+"|"+Hash(Path.Combine(stage,n)))));
                    next.Add(State);
                }
                foreach (string name in owned) {
                    File.Move(Path.Combine(root,name),Path.Combine(backup,name));
                    moved.Add(name);
                }
                foreach (string name in next) {
                    File.Move(Path.Combine(stage,name),Path.Combine(root,name));
                    added.Add(name);
                }
                if (!portable) {
                    string updated = string.Join(";",paths);
                    if (updated.Length > 32766) throw new IOException("PATH too long");
                    if (remove && flags.Contains(" +missingPath") && updated == "") env.DeleteValue("Path",false);
                    else if (original != updated) env.SetValue("Path",updated,kind);
                    try {
                        if (remove) Registry.CurrentUser.DeleteSubKey(Apps,false);
                        else using (var key = Registry.CurrentUser.CreateSubKey(Apps)) {
                            string command = "\"" + Path.Combine(root,"uninstall.exe") + "\"";
                            key.SetValue("DisplayName","fsh");
                            key.SetValue("DisplayVersion",System.Diagnostics.FileVersionInfo.GetVersionInfo(Path.Combine(root,"fsh.exe")).ProductVersion);
                            key.SetValue("InstallLocation",root);
                            key.SetValue("DisplayIcon",Path.Combine(root,"fsh.exe"));
                            key.SetValue("UninstallString",command);
                            key.SetValue("QuietUninstallString",command+" /S");
                            key.SetValue("NoModify",1);
                            key.SetValue("NoRepair",1);
                        }
                    } catch {
                        if (original == null) env.DeleteValue("Path",false);
                        else env.SetValue("Path",original,kind);
                        throw;
                    }
                    IntPtr result;
                    SendMessageTimeout(new IntPtr(0xffff),26,IntPtr.Zero,"Environment",2,1000,out result);
                }
                success = true;
            }
        } catch {
            foreach (var n in added) File.Delete(Path.Combine(root,n));
            foreach (var n in moved) File.Move(Path.Combine(backup,n),Path.Combine(root,n));
            moved.Clear();
            throw;
        } finally {
            if (success || moved.Count == 0) Directory.Delete(stage,true);
        }
        if (flags.Contains(" +createdBin") && selected.Length == 0 && Directory.Exists(bin) && !Directory.EnumerateFileSystemEntries(bin).Any()) Directory.Delete(bin);
        if (remove && flags.Contains(" +createdRoot") && !Directory.EnumerateFileSystemEntries(root).Any()) Directory.Delete(root);
    }
}
