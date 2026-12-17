& {
    $ErrorActionPreference = 'Stop'
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    try {
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $admins = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')
        $system = [Security.Principal.SecurityIdentifier]::new('S-1-5-18')
        $shared = __ADMIN__
        if (!$identity.Groups -or (($identity.Groups.Value -contains $admins.Value) -ne $shared)) {
            throw 'Windows group membership changed. Start the export again.'
        }
        $allowed = @($system, $admins)
        if ($shared) {
            $directory = [IO.Path]::Combine($env:ProgramData, 'ssh')
            $filename = 'administrators_authorized_keys'
            $owner = $admins
        } else {
            $directory = [IO.Path]::Combine($env:USERPROFILE, '.ssh')
            $filename = 'authorized_keys'
            $owner = $identity.User
            $allowed += $owner
        }
        $key = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('__KEY__')).Trim()
        $parts = $key -split '\s+', 3
        $pattern = '^\s*(?:(?:[^\s"\\]|"(?:[^"\\]|\\.)*")+\s+)?' + [regex]::Escape($parts[0]) + '\s+' + [regex]::Escape($parts[1]) + '(?:\s|$)'
        $folder = [IO.Directory]::CreateDirectory($directory)
        if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'The SSH directory is a reparse point.'
        }
        $path = [IO.Path]::Combine($directory, $filename)
        if ([IO.File]::Exists($path)) {
            if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
                throw 'The authorized keys file is a reparse point.'
            }
            $file = [IO.File]::Open($path, 'Open', 'ReadWrite', 'None')
        } else {
            # Set permissions at creation so the key is never written with inherited access.
            $acl = [Security.AccessControl.FileSecurity]::new()
            $acl.SetAccessRuleProtection($true, $false)
            $acl.SetOwner($owner)
            foreach ($sid in $allowed) {
                $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($sid, 'FullControl', 'Allow'))
            }
            $file = [IO.FileStream]::new($path, 'CreateNew', [Security.AccessControl.FileSystemRights]::FullControl, 'None', 4096, 'None', $acl)
        }
        try {
            $acl = $file.GetAccessControl()
            $sidType = [Security.Principal.SecurityIdentifier]
            if ($allowed.Value -notcontains $acl.GetOwner($sidType).Value) {
                throw 'Unexpected authorized keys file owner. Check its permissions.'
            }
            foreach ($rule in $acl.GetAccessRules($true, $true, $sidType)) {
                if ($rule.AccessControlType -eq 'Allow' -and $allowed.Value -notcontains $rule.IdentityReference.Value) {
                    throw 'The authorized keys file grants access to other accounts. Check its permissions.'
                }
            }
            if ($file.Length -gt 16MB) { throw 'The authorized keys file exceeds 16 MiB.' }
            $utf8 = [Text.UTF8Encoding]::new($false, $true)
            $reader = [IO.StreamReader]::new($file, $utf8, $false, 4096, $true)
            try { $content = $reader.ReadToEnd() } finally { $reader.Dispose() }
            if ($content.Contains([char]0)) { throw 'The authorized keys file must be UTF-8.' }
            $present = $false
            foreach ($line in ($content -split '\n')) {
                if ($line -notmatch '^\s*#' -and $line -cmatch $pattern) {
                    $present = $true
                    break
                }
            }
            if (!$present) {
                $prefix = if ($content.Length -and !$content.EndsWith([string][char]10)) { [string][char]10 } else { '' }
                $bytes = $utf8.GetBytes($prefix + $key + [char]10)
                $file.Position = $file.Length
                $file.Write($bytes, 0, $bytes.Length)
                $file.Flush()
            }
        } finally {
            $file.Dispose()
        }
        [Console]::WriteLine('ALUMNUS_OK')
    } catch {
        [Console]::Error.WriteLine($_.Exception.Message)
        exit 1
    }
}
