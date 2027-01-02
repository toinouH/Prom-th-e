// SPDX-License-Identifier: MIT
//! Écrit en JSON la fiche d'un héros, ses capacités, ses entités et les graphes
//! qui en portent la logique ; ou les entités posées sur une carte. Lit l'installation du joueur avec son DataTool ;
//! ne contient ni lecture de l'archive du jeu, ni déchiffrement, ni clé.

using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Runtime.Loader;

namespace StuDump;

internal static class Program
{
    private const string Usage =
        "Usage : stu-dump <dossier de DataTool.dll> <dossier du jeu> <héros, dans la langue du jeu, ou son identifiant 0x…> <dossier de sortie> [apparence]\n" +
        "        stu-dump <dossier de DataTool.dll> <dossier du jeu> carte:<nom ou numéro> <dossier de sortie>\n" +
        "        stu-dump <dossier de DataTool.dll> <dossier du jeu> famille:<numéro, 0C5 pour les modes de jeu> <dossier de sortie>\n" +
        "        stu-dump <dossier de DataTool.dll> <dossier du jeu> cite:<familles>:<identifiants, 1BF9.01C,…> <dossier de sortie>";

    private static int Main(string[] args)
    {
        if (args.Length is not (4 or 5))
        {
            Console.Error.WriteLine(Usage);
            return 2;
        }
        var (tool, game, hero, output) =
            (Path.GetFullPath(args[0]), Path.GetFullPath(args[1]), args[2], Path.GetFullPath(args[3]));
        if (!File.Exists(Path.Combine(tool, "DataTool.dll")))
            return Fail($"DataTool.dll est introuvable dans {tool}.");
        if (!File.Exists(Path.Combine(game, ".build.info")))
            return Fail($"{game} n'est pas un dossier d'installation (.build.info absent).");
        // Le dossier du jeu n'est que lu.
        if (Inside(output, game))
            return Fail("La sortie ne peut pas être dans le dossier du jeu.");
        if (Directory.Exists(output) && Directory.EnumerateFileSystemEntries(output).Any())
            return Fail($"{output} n'est pas vide.");

        AssemblyLoadContext.Default.Resolving += (context, name) =>
        {
            var path = Path.Combine(tool, name.Name + ".dll");
            return File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
        };
        AssemblyLoadContext.Default.ResolvingUnmanagedDll += (_, name) =>
        {
            var path = Path.Combine(tool, Path.ChangeExtension(name, ".dll"));
            return File.Exists(path) ? NativeLibrary.Load(path) : 0;
        };
        // DataTool cherche ses propres fichiers à côté du programme.
        AppDomain.CurrentDomain.SetData("APP_CONTEXT_BASE_DIRECTORY", tool + Path.DirectorySeparatorChar);
        try
        {
            return Run(game, hero, output, args.ElementAtOrDefault(4));
        }
        catch (Exception error)
        {
            return Fail(error.ToString());
        }
    }

    // À part : ses types viennent de DataTool, chargé après les vérifications.
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static int Run(string game, string hero, string output, string? skin) =>
        hero.Split(':', 2) switch
        {
            ["carte", var map] => Placed.Map(game, map, output),
            ["famille", var kind] => Dump.Family(game, kind, output),
            ["cite", var query] => Dump.Citing(game, query, output),
            _ => Dump.Hero(game, hero, output, skin),
        };

    internal static bool Inside(string path, string folder)
    {
        var relative = Path.GetRelativePath(folder, path);
        return !Path.IsPathRooted(relative) && relative != ".."
            && !relative.StartsWith(".." + Path.DirectorySeparatorChar);
    }

    private static int Fail(string message)
    {
        Console.Error.WriteLine(message);
        return 1;
    }
}
