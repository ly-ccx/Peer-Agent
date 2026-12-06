package app.peer.mobile

enum class DiffKind { Context, Added, Removed, Hunk, Note }
data class DiffLine(val kind: DiffKind, val text: String, val old: Int? = null, val new: Int? = null)
data class DiffFile(val path: String, val lines: List<DiffLine>)
private val hunk = Regex("^@@ -(\\d+)(?:,(\\d+))? \\+(\\d+)(?:,(\\d+))? @@.*")

fun parseDiff(patch: String, fallbackPath: String): List<DiffFile> {
    val files = mutableListOf<DiffFile>()
    var path = fallbackPath
    var lines = mutableListOf<DiffLine>()
    var old: Int? = null
    var new: Int? = null
    var oldRemaining = 0
    var newRemaining = 0
    fun flush() {
        if (lines.isNotEmpty()) files += DiffFile(path, lines)
        lines = mutableListOf()
        old = null
        new = null
        oldRemaining = 0
        newRemaining = 0
    }
    for (line in patch.lineSequence()) {
        val header = hunk.matchEntire(line)
        val insideHunk = oldRemaining > 0 || newRemaining > 0
        when {
            line.startsWith("diff --git ") -> {
                flush()
                path = line.substringAfter(" b/", fallbackPath)
            }
            !insideHunk && line.startsWith("--- ") -> {
                if (lines.isNotEmpty()) flush()
                val previous = line.drop(4).substringBefore('\t')
                if (previous != "/dev/null") path = previous.removePrefix("a/")
            }
            !insideHunk && line.startsWith("+++ ") -> {
                val next = line.drop(4).substringBefore('\t')
                if (next != "/dev/null") path = next.removePrefix("b/")
            }
            header != null -> {
                old = header.groupValues[1].toIntOrNull()
                new = header.groupValues[3].toIntOrNull()
                oldRemaining = header.groupValues[2].toIntOrNull() ?: 1
                newRemaining = header.groupValues[4].toIntOrNull() ?: 1
                lines += DiffLine(DiffKind.Hunk, line)
            }
            line.startsWith("+") -> {
                lines += DiffLine(DiffKind.Added, line.drop(1), new = new)
                new = new?.plus(1)
                newRemaining--
            }
            line.startsWith("-") -> {
                lines += DiffLine(DiffKind.Removed, line.drop(1), old = old)
                old = old?.plus(1)
                oldRemaining--
            }
            line.startsWith(" ") -> {
                lines += DiffLine(DiffKind.Context, line.drop(1), old, new)
                old = old?.plus(1)
                oldRemaining--
                new = new?.plus(1)
                newRemaining--
            }
            line.startsWith("\\") || line.startsWith("Binary files ") -> lines += DiffLine(DiffKind.Note, line)
        }
    }
    flush()
    return files
}

fun pairedLines(lines: List<DiffLine>): List<Pair<DiffLine?, DiffLine?>> = buildList {
    var index = 0
    while (index < lines.size) {
        val line = lines[index]
        if (line.kind != DiffKind.Added && line.kind != DiffKind.Removed) {
            add(line to line)
            index++
        } else {
            val old = mutableListOf<DiffLine>()
            val new = mutableListOf<DiffLine>()
            while (index < lines.size && lines[index].kind in listOf(DiffKind.Added, DiffKind.Removed)) {
                val changed = lines[index++]
                if (changed.kind == DiffKind.Removed) old += changed else new += changed
            }
            repeat(maxOf(old.size, new.size)) { row -> add(old.getOrNull(row) to new.getOrNull(row)) }
        }
    }
}
