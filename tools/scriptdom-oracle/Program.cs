// CI-only validation oracle: parses every conformance fixture with Microsoft
// SqlScriptDOM (TSql160Parser for SQL Server 2022, TSql170Parser for 2025) and
// writes accept/reject plus parse error numbers and offsets as JSON.
//
// Inline SQL entries of an optional divergence registry are parsed too and
// reported under the entry id.
//
// usage: ScriptDomOracle <conformance/manifest.json> <output.json> [divergences.json]
using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.SqlServer.TransactSql.ScriptDom;

if (args.Length is not (2 or 3))
{
    Console.Error.WriteLine("usage: ScriptDomOracle <conformance/manifest.json> <output.json> [divergences.json]");
    return 2;
}

var manifestPath = Path.GetFullPath(args[0]);
var corpusRoot = Path.GetDirectoryName(manifestPath)!;
var fixtureFiles = JsonDocument.Parse(File.ReadAllText(manifestPath))
    .RootElement.GetProperty("fixtures").EnumerateArray()
    .Select(element => element.GetString()!);

var versions = new (string Version, Func<TSqlParser> Create)[]
{
    ("2022", () => new TSql160Parser(initialQuotedIdentifiers: true)),
    ("2025", () => new TSql170Parser(initialQuotedIdentifiers: true)),
};

// GO is a client batch separator, not T-SQL; split on it like sqlcmd does.
var separator = new Regex(@"^[ \t]*GO[ \t]*(?:\d+[ \t]*)?(?:--.*)?$", RegexOptions.IgnoreCase);

var cases = new List<(string Id, string Sql)>();
foreach (var relative in fixtureFiles)
{
    using var fixture = JsonDocument.Parse(File.ReadAllText(Path.Combine(corpusRoot, relative)));
    cases.Add((
        fixture.RootElement.GetProperty("case_id").GetString()!,
        File.ReadAllText(Path.Combine(corpusRoot, fixture.RootElement.GetProperty("sql_file").GetString()!))));
}
if (args.Length == 3)
{
    using var registry = JsonDocument.Parse(File.ReadAllText(args[2]));
    foreach (var entry in registry.RootElement.GetProperty("entries").EnumerateArray())
    {
        if (entry.TryGetProperty("sql", out var inline))
        {
            cases.Add((entry.GetProperty("id").GetString()!, inline.GetString()!));
        }
    }
}

var rows = new List<object>();
foreach (var (id, sql) in cases.OrderBy(item => item.Id, StringComparer.Ordinal))
{
    foreach (var (version, create) in versions)
    {
        var errors = new List<object>();
        var statements = 0;
        foreach (var (batch, start) in Batches(sql))
        {
            using var reader = new StringReader(batch);
            var fragment = create().Parse(reader, out var parseErrors);
            statements += (fragment as TSqlScript)?.Batches.Sum(item => item.Statements.Count) ?? 0;
            foreach (var error in parseErrors)
            {
                errors.Add(new { number = error.Number, offset = start + error.Offset, line = error.Line, column = error.Column, message = error.Message });
            }
        }
        rows.Add(new { fixture = id, version, result = errors.Count == 0 ? "accepted" : "rejected", statements, errors });
    }
}

var assembly = typeof(TSqlParser).Assembly;
var report = new
{
    scriptdom = assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion ?? assembly.GetName().Version?.ToString(),
    parsers = new { v2022 = nameof(TSql160Parser), v2025 = nameof(TSql170Parser) },
    rows,
};
Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(args[1]))!);
File.WriteAllText(args[1], JsonSerializer.Serialize(report, new JsonSerializerOptions { WriteIndented = true }) + "\n");
Console.WriteLine($"ScriptDom {report.scriptdom}: {rows.Count} results");
return 0;

IEnumerable<(string Batch, int Start)> Batches(string text)
{
    var batch = new System.Text.StringBuilder();
    var batchStart = 0;
    var position = 0;
    foreach (var line in text.Split('\n'))
    {
        var content = line.TrimEnd('\r');
        if (separator.IsMatch(content))
        {
            yield return (batch.ToString(), batchStart);
            batch.Clear();
            batchStart = position + line.Length + 1;
        }
        else
        {
            batch.Append(line).Append('\n');
        }
        position += line.Length + 1;
    }
    yield return (batch.ToString(), batchStart);
}
