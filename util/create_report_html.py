#!/usr/bin/env python3

import argparse
import json
import logging
import os
import re
import sys

import pandas as pd
from jinja2 import Template

logging.basicConfig(level=logging.INFO, format='%(asctime)s - %(levelname)s - %(message)s')


def main(args):
    """
    """
    parser = argparse.ArgumentParser(description='Create a report HTML page')
    parser.add_argument('report',
                        type=argparse.FileType('r'),
                        help='TSV report to convert to HTML')
    parser.add_argument('context',
                        type=argparse.FileType('r'),
                        help='Ontology prefixes')
    parser.add_argument('template',
                        type=argparse.FileType('r'),
                        help='The template file to use')
    parser.add_argument('title',
                        type=str,
                        help='HTML page title')
    parser.add_argument('outfile',
                        type=argparse.FileType('w'),
                        help='Output report HTML file')
    parser.add_argument('limitlines',
                        type=int,
                        help='Parameter to limit lines', nargs='?', default=50)
    parser.add_argument('--output-report',
                        type=argparse.FileType('w'),
                        help='Where to write the TSV linked from the HTML page: '
                             'the sampled report when the input is longer than '
                             'limitlines, otherwise a copy of the input')
    args = parser.parse_args()

    context = json.load(args.context)['@context']

    error_count_rule = {}
    error_count_level = {}
    report = pd.DataFrame()
    report_filtered = pd.DataFrame()

    try:
        # Read every cell as literal text so values like "NA" or "null" are kept as-is
        report = pd.read_csv(args.report, sep="\t", dtype=str, keep_default_na=False)

        # Get sample of each level only for ROBOT report
        if "Level" in report.columns and "Rule Name" in report.columns:
            error_count_level = report["Level"].value_counts()
            error_count_rule = report["Rule Name"].value_counts()

            required_columns = ["Level", "Rule Name", "Subject", "Property", "Value"]
            missing_columns = [col for col in required_columns if col not in report.columns]
            if missing_columns:
                raise KeyError(f"Missing columns in report: {missing_columns}")

            errors = report[report["Level"] == "ERROR"][required_columns]
            others = report[report["Level"] != "ERROR"][required_columns]

            if len(errors) >= args.limitlines:
                report_filtered = errors.head(args.limitlines)
            else:
                rest = args.limitlines - len(errors)

                # Shuffle, then number the rows inside each (Level, Rule Name) group.
                # Taking the lowest numbers first gives one row from every rule
                # before a second row from any rule, so each rule type is shown.
                shuffled = others.sample(frac=1, random_state=0)
                order = shuffled.groupby(["Level", "Rule Name"]).cumcount()
                sample = shuffled.loc[order.sort_values(kind="stable").index[:rest]]

                # Show WARN before INFO, grouped by rule
                level_order = {"ERROR": 0, "WARN": 1, "INFO": 2}
                sample = sample.sort_values(
                    ["Level", "Rule Name"],
                    key=lambda s: s.map(level_order) if s.name == "Level" else s,
                )
                report_filtered = pd.concat([errors, sample])
        else:
            report_filtered = report.head(args.limitlines)
    except pd.errors.EmptyDataError:
        logging.warning("Report %s is empty", args.report.name)

    if args.output_report:
        # Write the sample only when the report is too long; otherwise keep every row
        if len(report) > args.limitlines:
            report_filtered.to_csv(args.output_report, sep="\t", index=False)
        elif len(report.columns) > 0:  # keep header-only reports; skip empty input
            report.to_csv(args.output_report, sep="\t", index=False)
        args.output_report.close()
        download_file = args.output_report.name
    else:
        download_file = args.report.name

    # Load Jinja2 template
    template = Template(args.template.read())

    # Generate the HTML output
    res = template.render(contents=report_filtered.reset_index(drop=True),
                          maybe_get_link=maybe_get_link,
                          context=context,
                          title=args.title,
                          file=os.path.basename(download_file),
                          error_count_rule=error_count_rule,
                          error_count_level=error_count_level,
                          class_map=class_map
                          )

    args.outfile.write(res)


def maybe_get_link(cell, context):
    """
    Returns an HTML link for the given cell value if it matches certain patterns.

    Args:
        cell (str): The cell value to check for link patterns.
        context (dict): A dictionary containing prefix-context mappings.

    Returns:
        str: An HTML link if a matching pattern is found, otherwise the original cell value.

    """
    url = None
    if cell in report_doc_map:
        # First check if it is a ROBOT report link
        url = report_doc_map[cell]
    else:
        # Otherwise try to parse as CURIE or IRI
        curie = re.search(r'([A-Za-z0-9_]+):([A-Za-z0-9-]+)', cell)
        if curie:
            # This is a CURIE
            prefix = curie.group(1)
            local_id = curie.group(2)
            if prefix in context:
                namespace = context[prefix]["@id"]
                url = namespace + local_id
            elif prefix in other_prefixes:
                namespace = other_prefixes[prefix]
                url = namespace + local_id
        # IRIs might be in angle brackets
        iri = re.search(r'(http://purl.obolibrary.org/obo/[^ <>]+)', cell)
        if iri:
            url = iri.group(1)
    if url:
        return f'<a href="{url}" target="_blank" rel="noopener noreferrer">{cell}</a>'
    return cell


# CSS classes for each level
class_map = {
    'PASS': 'table-success',
    'INFO': 'table-info',
    'WARN': 'table-warning',
    'ERROR': 'table-danger'
}

other_prefixes = {
    'terms': 'http://purl.org/dc/terms/',
    'dc': 'http://purl.org/dc/elements/1.1/',
    'oboInOwl': 'http://www.geneontology.org/formats/oboInOwl#',
    'owl': 'http://www.w3.org/2002/07/owl#',
    'rdfs': 'http://www.w3.org/2000/01/rdf-schema#',
    'rdf': 'http://www.w3.org/1999/02/22-rdf-syntax-ns#'
}

report_doc_map = {
    'annotation_whitespace':
        'http://robot.obolibrary.org/report_queries/annotation_whitespace',
    'deprecated_boolean_datatype':
        'http://robot.obolibrary.org/report_queries/deprecated_boolean_datatype',
    'deprecated_class_reference':
        'http://robot.obolibrary.org/report_queries/deprecated_class_reference',
    'deprecated_property_reference':
        'http://robot.obolibrary.org/report_queries/deprecated_property_reference',
    'duplicate_definition':
        'http://robot.obolibrary.org/report_queries/duplicate_definition',
    'duplicate_exact_synonym':
        'http://robot.obolibrary.org/report_queries/duplicate_exact_synonym',
    'duplicate_label_synonym':
        'http://robot.obolibrary.org/report_queries/duplicate_label_synonym',
    'duplicate_label':
        'http://robot.obolibrary.org/report_queries/duplicate_label',
    'duplicate_scoped_synonym':
        'http://robot.obolibrary.org/report_queries/duplicate_scoped_synonym',
    'equivalent_class_axiom_no_genus':
        'https://robot.obolibrary.org/report_queries/equivalent_class_axiom_no_genus',
    'equivalent_pair':
        'http://robot.obolibrary.org/report_queries/equivalent_pair',
    'illegal_use_of_built_in_vocabulary':
        'https://robot.obolibrary.org/report_queries/illegal_use_of_built_in_vocabulary',
    'invalid_xref':
        'http://robot.obolibrary.org/report_queries/invalid_xref',
    'label_formatting':
        'http://robot.obolibrary.org/report_queries/label_formatting',
    'label_whitespace':
        'http://robot.obolibrary.org/report_queries/label_whitespace',
    'lowercase_definition':
        'http://robot.obolibrary.org/report_queries/lowercase_definition',
    'missing_definition':
        'http://robot.obolibrary.org/report_queries/missing_definition',
    'missing_label':
        'http://robot.obolibrary.org/report_queries/missing_label',
    'missing_obsolete_label':
        'http://robot.obolibrary.org/report_queries/missing_obsolete_label',
    'missing_ontology_description':
        'http://robot.obolibrary.org/report_queries/missing_ontology_description',
    'missing_ontology_license':
        'http://robot.obolibrary.org/report_queries/missing_ontology_license',
    'missing_ontology_title':
        'http://robot.obolibrary.org/report_queries/missing_ontology_title',
    'missing_subset_declaration':
        'https://robot.obolibrary.org/report_queries/missing_subset_declaration',
    'missing_superclass':
        'http://robot.obolibrary.org/report_queries/missing_superclass',
    'misused_obsolete_label':
        'http://robot.obolibrary.org/report_queries/misused_obsolete_label',
    'misused_replaced_by':
        'https://robot.obolibrary.org/report_queries/misused_replaced_by',
    'multiple_definitions':
        'http://robot.obolibrary.org/report_queries/multiple_definitions',
    'multiple_equivalent_classes':
        'http://robot.obolibrary.org/report_queries/multiple_equivalent_classes',
    'multiple_equivalent_class_definitions':
        'https://robot.obolibrary.org/report_queries/multiple_equivalent_class_definitions',
    'multiple_labels':
        'http://robot.obolibrary.org/report_queries/multiple_labels',
}


if __name__ == '__main__':
    main(sys.argv)
