// Stands in for a worklet that stops reading: it closes its stdin and stays.
'use strict'

require('fs').closeSync(0)
setInterval(() => {}, 1000)
